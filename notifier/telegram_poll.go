package notifier

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"

	tgbotapi "github.com/OvyFlash/telegram-bot-api"
	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/util/proxyx"
)

// Telegram button callback receiver: getUpdates long polling.
//
// The service is LAN-only with no inbound port, so button taps can only
// arrive by polling — a webhook would need a public HTTPS endpoint. The
// price is exclusivity: one bot token has exactly one updates consumer.
// Enabling buttons on a profile therefore takes over ALL updates for that
// token (offset acknowledgement consumes ordinary messages too, even
// though we subscribe to callback_query only). The console warns about
// this at the toggle and the docs recommend a dedicated bot.
//
// Failure behaviour is strict: polling is fully isolated from sending.
// Its own HTTP client, its own goroutines, its own backoff; a dead poller
// only means buttons stop answering, notifications keep flowing.

// Seams for tests (mock Bot API) and tuning.
var (
	telegramAPIBase         = "https://api.telegram.org"
	telegramPollTimeout     = 50 * time.Second
	telegramConflictBackoff = 5 * time.Minute
	telegramMaxErrorBackoff = 60 * time.Second
	telegramAnswerTimeout   = 10 * time.Second
)

// TelegramButtonStatus is the console-facing state of one profile's
// button path.
type TelegramButtonStatus struct {
	Profile    int        `json:"profile"`
	State      string     `json:"state"` // not_enabled | incomplete | starting | polling | conflict | webhook_conflict | error
	LastError  string     `json:"last_error,omitempty"`
	LastPollOK *time.Time `json:"last_poll_ok,omitempty"`
}

type telegramPoller struct {
	key      string // token hash
	token    string
	chats    map[int64]bool
	proxy    string
	identity string // chats+proxy fingerprint for reconciliation
	profiles []int

	cancel context.CancelFunc
	done   chan struct{}

	mu        sync.Mutex
	state     string
	lastError string
	lastOK    time.Time
}

func (p *telegramPoller) setState(state, lastErr string) {
	p.mu.Lock()
	p.state = state
	if lastErr != "" {
		p.lastError = lastErr
	}
	if state == "polling" {
		p.lastOK = time.Now()
		p.lastError = ""
	}
	p.mu.Unlock()
}

var telegramPollers = struct {
	mu      sync.Mutex
	running map[string]*telegramPoller
	seen    map[string]bool // tokens that have run in this process
}{
	running: make(map[string]*telegramPoller),
	seen:    make(map[string]bool),
}

func telegramTokenKey(token string) string {
	sum := sha256.Sum256([]byte(token))
	return hex.EncodeToString(sum[:16])
}

// ReconcileTelegramPollers aligns the running pollers with the live
// config: one poller per unique token among buttons-enabled profiles,
// whitelist = those profiles' chat IDs. Called at startup and after every
// config reload. Old pollers are stopped (and waited out) before new ones
// start, so a reload can never double-poll the same token against itself.
func ReconcileTelegramPollers() {
	type desired struct {
		token    string
		chats    map[int64]bool
		proxy    string
		profiles []int
	}
	want := make(map[string]*desired)
	for i, profile := range config.ConfigData.Alerts.Telegram {
		if !profile.ButtonsEnabled || profile.Token == "" || profile.ChatID == 0 {
			continue
		}
		key := telegramTokenKey(profile.Token)
		d, ok := want[key]
		if !ok {
			d = &desired{token: profile.Token, chats: make(map[int64]bool), proxy: profile.Proxy}
			want[key] = d
		}
		d.chats[profile.ChatID] = true
		d.profiles = append(d.profiles, i)
	}
	// The effective proxy also depends on the global setting; fold it into
	// the identity so a global-proxy change restarts pollers too.
	globalProxy := config.ConfigData.Alerts.General.Proxy.URL

	telegramPollers.mu.Lock()
	defer telegramPollers.mu.Unlock()

	for key, p := range telegramPollers.running {
		d, ok := want[key]
		if ok && p.identity == telegramPollerIdentity(d.chats, d.proxy, globalProxy) {
			p.profiles = d.profiles
			delete(want, key)
			continue
		}
		p.cancel()
		<-p.done
		delete(telegramPollers.running, key)
		log.Info().Msg("Telegram button poller stopped (config changed)")
	}
	for key, d := range want {
		ctx, cancel := context.WithCancel(context.Background())
		p := &telegramPoller{
			key:      key,
			token:    d.token,
			chats:    d.chats,
			proxy:    d.proxy,
			identity: telegramPollerIdentity(d.chats, d.proxy, globalProxy),
			profiles: d.profiles,
			cancel:   cancel,
			done:     make(chan struct{}),
			state:    "starting",
		}
		// First start of this token in this process: clicks queued while
		// the service was down must not execute late (a "静默 1 小时"
		// tapped two hours ago). Later restarts (config reloads) execute
		// normally — the previous poller was alive moments ago.
		dropFirst := !telegramPollers.seen[key]
		telegramPollers.seen[key] = true
		telegramPollers.running[key] = p
		go p.run(ctx, dropFirst)
		log.Info().Ints("profiles", d.profiles).Msg("Telegram button poller starting")
	}
}

func telegramPollerIdentity(chats map[int64]bool, proxy, globalProxy string) string {
	ids := make([]string, 0, len(chats))
	for id := range chats {
		ids = append(ids, fmt.Sprint(id))
	}
	sort.Strings(ids)
	return strings.Join(ids, ",") + "|" + proxy + "|" + globalProxy
}

// TelegramButtonStatuses reports every Telegram profile's button-path
// state for the console.
func TelegramButtonStatuses() []TelegramButtonStatus {
	telegramPollers.mu.Lock()
	byProfile := make(map[int]*telegramPoller)
	for _, p := range telegramPollers.running {
		for _, idx := range p.profiles {
			byProfile[idx] = p
		}
	}
	telegramPollers.mu.Unlock()

	out := make([]TelegramButtonStatus, 0, len(config.ConfigData.Alerts.Telegram))
	for i, profile := range config.ConfigData.Alerts.Telegram {
		st := TelegramButtonStatus{Profile: i, State: "not_enabled"}
		switch {
		case !profile.ButtonsEnabled:
		case profile.Token == "" || profile.ChatID == 0:
			st.State = "incomplete"
		default:
			if p, ok := byProfile[i]; ok {
				p.mu.Lock()
				st.State = p.state
				st.LastError = p.lastError
				if !p.lastOK.IsZero() {
					ok := p.lastOK
					st.LastPollOK = &ok
				}
				p.mu.Unlock()
			} else {
				st.State = "starting"
			}
		}
		out = append(out, st)
	}
	return out
}

// --- Bot API client (raw HTTP: full control of timeout/offset) ---

type telegramAPIError struct {
	Code       int
	Desc       string
	RetryAfter int
}

func (e *telegramAPIError) Error() string {
	return fmt.Sprintf("telegram api %d: %s", e.Code, e.Desc)
}

func (p *telegramPoller) sanitize(s string) string {
	// Request errors embed the URL, which embeds the token. Never let it
	// reach logs or the console.
	if p.token != "" {
		s = strings.ReplaceAll(s, p.token, "***")
	}
	return s
}

func (p *telegramPoller) call(ctx context.Context, client *http.Client, method string, payload any) (json.RawMessage, error) {
	body, err := json.Marshal(payload)
	if err != nil {
		return nil, err
	}
	url := telegramAPIBase + "/bot" + p.token + "/" + method
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, url, bytes.NewReader(body))
	if err != nil {
		return nil, fmt.Errorf("%s", p.sanitize(err.Error()))
	}
	req.Header.Set("Content-Type", "application/json")
	resp, err := client.Do(req)
	if err != nil {
		return nil, fmt.Errorf("%s", p.sanitize(err.Error()))
	}
	defer resp.Body.Close()
	data, err := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	if err != nil {
		return nil, err
	}
	var envelope struct {
		OK          bool            `json:"ok"`
		Result      json.RawMessage `json:"result"`
		ErrorCode   int             `json:"error_code"`
		Description string          `json:"description"`
		Parameters  struct {
			RetryAfter int `json:"retry_after"`
		} `json:"parameters"`
	}
	if err := json.Unmarshal(data, &envelope); err != nil {
		return nil, fmt.Errorf("telegram api: undecodable response (http %d)", resp.StatusCode)
	}
	if !envelope.OK {
		return nil, &telegramAPIError{Code: envelope.ErrorCode, Desc: envelope.Description, RetryAfter: envelope.Parameters.RetryAfter}
	}
	return envelope.Result, nil
}

type telegramUpdate struct {
	UpdateID      int64 `json:"update_id"`
	CallbackQuery *struct {
		ID   string `json:"id"`
		Data string `json:"data"`
		From struct {
			ID int64 `json:"id"`
		} `json:"from"`
		Message *struct {
			MessageID int `json:"message_id"`
			Chat      struct {
				ID int64 `json:"id"`
			} `json:"chat"`
		} `json:"message"`
	} `json:"callback_query"`
}

// --- offset persistence (telegram_state.json next to the config file) ---

type telegramStateFile struct {
	Offsets map[string]int64 `json:"offsets"`
}

var telegramStateMu sync.Mutex

func telegramStatePath() string {
	return filepath.Join(filepath.Dir(config.ConfigFile), "telegram_state.json")
}

func loadTelegramOffset(key string) (int64, bool) {
	telegramStateMu.Lock()
	defer telegramStateMu.Unlock()
	data, err := os.ReadFile(telegramStatePath())
	if err != nil {
		return 0, false
	}
	var state telegramStateFile
	if err := json.Unmarshal(data, &state); err != nil {
		return 0, false
	}
	offset, ok := state.Offsets[key]
	return offset, ok
}

func saveTelegramOffset(key string, offset int64) {
	telegramStateMu.Lock()
	defer telegramStateMu.Unlock()
	state := telegramStateFile{Offsets: make(map[string]int64)}
	if data, err := os.ReadFile(telegramStatePath()); err == nil {
		_ = json.Unmarshal(data, &state)
		if state.Offsets == nil {
			state.Offsets = make(map[string]int64)
		}
	}
	state.Offsets[key] = offset
	data, err := json.Marshal(state)
	if err != nil {
		return
	}
	// tmp + rename so a crash cannot leave a half-written state file
	// (a lost offset replays up to 24h of taps after restart).
	tmp := telegramStatePath() + ".tmp"
	if err := os.WriteFile(tmp, data, 0644); err != nil {
		log.Warn().Err(err).Msg("Unable to save telegram poller state")
		return
	}
	if err := os.Rename(tmp, telegramStatePath()); err != nil {
		log.Warn().Err(err).Msg("Unable to save telegram poller state")
	}
}

// --- poll loop ---

func (p *telegramPoller) run(ctx context.Context, dropFirstBatch bool) {
	defer close(p.done)
	// Dedicated client: timeout must exceed the long-poll timeout or we
	// cut our own connection and lose/duplicate updates in flight.
	client := proxyx.Client(p.proxy, telegramPollTimeout+10*time.Second, false)
	shortClient := proxyx.Client(p.proxy, telegramAnswerTimeout, false)

	backoff := 2 * time.Second
	sleep := func(d time.Duration) bool {
		select {
		case <-ctx.Done():
			return false
		case <-time.After(d):
			return true
		}
	}

	// Precheck: an active webhook means this bot is consumed elsewhere.
	// Never delete it unilaterally — report and re-check periodically so
	// removing it (or switching to a dedicated bot) recovers on its own.
	for {
		raw, err := p.call(ctx, shortClient, "getWebhookInfo", map[string]any{})
		if err != nil {
			if ctx.Err() != nil {
				return
			}
			p.setState("error", err.Error())
			log.Warn().Err(err).Msg("Telegram button poller: webhook precheck failed")
			if !sleep(backoff) {
				return
			}
			backoff = min(backoff*2, telegramMaxErrorBackoff)
			continue
		}
		var info struct {
			URL string `json:"url"`
		}
		_ = json.Unmarshal(raw, &info)
		if info.URL != "" {
			p.setState("webhook_conflict", "该 bot 已设置 webhook（在别处被使用），按钮未启用。请换专用 bot，或自行删除其 webhook。")
			log.Warn().Msg("Telegram button poller: bot has an active webhook; not polling (webhook left untouched)")
			if !sleep(telegramConflictBackoff) {
				return
			}
			continue
		}
		break
	}
	backoff = 2 * time.Second

	offset, known := loadTelegramOffset(p.key)
	if !known {
		// First enable: drain the backlog so taps queued before buttons
		// existed never execute. offset=-1 returns only the queue tail.
		raw, err := p.call(ctx, shortClient, "getUpdates", map[string]any{
			"offset": -1, "limit": 1, "timeout": 0,
			"allowed_updates": []string{"callback_query"},
		})
		if err == nil {
			var updates []telegramUpdate
			if json.Unmarshal(raw, &updates) == nil && len(updates) > 0 {
				offset = updates[len(updates)-1].UpdateID + 1
			}
		} else if ctx.Err() != nil {
			return
		} else {
			log.Warn().Err(err).Msg("Telegram button poller: backlog drain failed, starting from live queue")
		}
		saveTelegramOffset(p.key, offset)
		dropFirstBatch = false // drained already; live taps execute
	}

	firstBatch := true
	for {
		if ctx.Err() != nil {
			return
		}
		raw, err := p.call(ctx, client, "getUpdates", map[string]any{
			"offset":          offset,
			"timeout":         int(telegramPollTimeout.Seconds()),
			"allowed_updates": []string{"callback_query"},
		})
		if err != nil {
			if ctx.Err() != nil {
				return
			}
			if apiErr, ok := err.(*telegramAPIError); ok {
				switch apiErr.Code {
				case 409:
					// Another consumer holds this token (or a webhook
					// appeared). Long backoff: tight retries just fight
					// the other consumer and split the taps.
					p.setState("conflict", "同 token 在别处被轮询或已设 webhook（409）。请确认该 bot 只在这里启用按钮，或换专用 bot。")
					log.Warn().Err(err).Msg("Telegram button poller: 409 conflict, backing off")
					if !sleep(telegramConflictBackoff) {
						return
					}
					continue
				case 429:
					wait := time.Duration(apiErr.RetryAfter) * time.Second
					if wait <= 0 || wait > 2*time.Minute {
						wait = time.Minute
					}
					p.setState("error", err.Error())
					if !sleep(wait) {
						return
					}
					continue
				}
			}
			p.setState("error", err.Error())
			log.Warn().Err(err).Msg("Telegram button poller: getUpdates failed")
			if !sleep(backoff) {
				return
			}
			backoff = min(backoff*2, telegramMaxErrorBackoff)
			continue
		}
		backoff = 2 * time.Second
		p.setState("polling", "")

		var updates []telegramUpdate
		if err := json.Unmarshal(raw, &updates); err != nil {
			log.Warn().Err(err).Msg("Telegram button poller: undecodable updates")
			continue
		}
		drop := firstBatch && dropFirstBatch
		firstBatch = false
		for _, update := range updates {
			if update.UpdateID >= offset {
				offset = update.UpdateID + 1
			}
			if update.CallbackQuery == nil {
				continue
			}
			if drop {
				// Queued while the service was down: do not execute
				// late. Answer best-effort (likely expired) so the
				// tapper sees why nothing happened if still fresh.
				p.answer(ctx, shortClient, update.CallbackQuery.ID, "服务重启期间的点击未执行，请重新点按")
				continue
			}
			p.handleCallback(ctx, shortClient, update)
		}
		if len(updates) > 0 {
			saveTelegramOffset(p.key, offset)
		}
	}
}

func (p *telegramPoller) answer(ctx context.Context, client *http.Client, queryID, text string) {
	_, err := p.call(ctx, client, "answerCallbackQuery", map[string]any{
		"callback_query_id": queryID,
		"text":              text,
	})
	if err != nil && ctx.Err() == nil {
		// "query is too old" and friends: the tap already happened,
		// retrying the answer only reproduces the error.
		log.Debug().Err(err).Msg("Telegram answerCallbackQuery failed (ignored)")
	}
}

func (p *telegramPoller) handleCallback(ctx context.Context, client *http.Client, update telegramUpdate) {
	cb := update.CallbackQuery
	if cb.Message == nil || !p.chats[cb.Message.Chat.ID] {
		log.Warn().Int64("chat_id", chatIDOf(update)).Msg("Telegram button tap from unconfigured chat ignored")
		p.answer(ctx, client, cb.ID, "此按钮不适用于当前聊天")
		return
	}
	parsed, err := parseTelegramCallback(cb.Data)
	if err != nil {
		p.answer(ctx, client, cb.ID, "按钮已失效")
		return
	}
	// Apply is local and fast; answer immediately after, then swap the
	// keyboard. Caption is never touched here, so GenAI text edits and
	// button state cannot fight.
	toast, keyboard := applyTelegramCallback(parsed)
	p.answer(ctx, client, cb.ID, toast)
	if keyboard != nil {
		p.editMarkup(ctx, client, cb.Message.Chat.ID, cb.Message.MessageID, keyboard)
	}
}

func chatIDOf(update telegramUpdate) int64 {
	if update.CallbackQuery != nil && update.CallbackQuery.Message != nil {
		return update.CallbackQuery.Message.Chat.ID
	}
	return 0
}

func (p *telegramPoller) editMarkup(ctx context.Context, client *http.Client, chatID int64, messageID int, keyboard *tgbotapi.InlineKeyboardMarkup) {
	_, err := p.call(ctx, client, "editMessageReplyMarkup", map[string]any{
		"chat_id":      chatID,
		"message_id":   messageID,
		"reply_markup": keyboard,
	})
	if err != nil && ctx.Err() == nil {
		// "message is not modified" (double tap) and 429s land here:
		// server-side mute state is already correct, the next edit or
		// notification renders the right keyboard.
		log.Debug().Err(err).Msg("Telegram editMessageReplyMarkup failed (ignored)")
	}
}
