package notifier

// Mock-delivery coverage for the six channels whose send paths had no
// tests (SMTP, Discord, Mattermost, Matrix, Signal, Apprise API) plus
// error-classification completion for Gotify/ntfy/Pushover. Every
// receiver is a local httptest server (or a fake SMTP listener); no
// real provider is contacted. Real-channel behaviour stays unverified.

import (
	"bufio"
	"bytes"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"mime"
	"mime/multipart"
	"net"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync"
	"testing"
	"testing/fstest"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

type gtBCaptured struct {
	mu     sync.Mutex
	reqs   []gtBRequest
	status int
	body   string
	delay  time.Duration
}

type gtBRequest struct {
	Method string
	Path   string
	Header http.Header
	Body   []byte
}

func (c *gtBCaptured) handler(w http.ResponseWriter, r *http.Request) {
	body, _ := io.ReadAll(r.Body)
	c.mu.Lock()
	c.reqs = append(c.reqs, gtBRequest{r.Method, r.URL.Path, r.Header.Clone(), body})
	status, respBody, delay := c.status, c.body, c.delay
	c.mu.Unlock()
	if delay > 0 {
		time.Sleep(delay)
	}
	if status == 429 {
		w.Header().Set("Retry-After", "7")
	}
	w.Header().Set("Content-Type", "application/json")
	if status != 0 {
		w.WriteHeader(status)
	}
	if respBody != "" {
		io.WriteString(w, respBody)
	}
}

func (c *gtBCaptured) all() []gtBRequest {
	c.mu.Lock()
	defer c.mu.Unlock()
	return append([]gtBRequest(nil), c.reqs...)
}

func (c *gtBCaptured) last(t *testing.T) gtBRequest {
	t.Helper()
	reqs := c.all()
	if len(reqs) == 0 {
		t.Fatal("mock receiver got no request")
	}
	return reqs[len(reqs)-1]
}

// gtBSetup installs minimal templates, a known config and bounded HTTP
// timeouts/attempts, restoring everything afterwards.
func gtBSetup(t *testing.T) {
	t.Helper()
	origTemplates := TemplateFiles
	TemplateFiles = fstest.MapFS{
		"templates/markdown.template":  {Data: []byte("**{{ .Label }}** at {{ .Camera }}")},
		"templates/plaintext.template": {Data: []byte("{{ .Label }} at {{ .Camera }}")},
		"templates/html.template":      {Data: []byte("<b>{{ .Label }}</b> at {{ .Camera }}")},
	}
	origConfig := config.ConfigData
	origTimeout, origAttempts, origRetry := util.HTTPTimeout, util.HTTPMaxAttempts, util.StatusRetryEnabled
	util.HTTPTimeout, util.HTTPMaxAttempts, util.StatusRetryEnabled = 3, 1, false
	config.ConfigData = config.Config{
		Frigate: models.Frigate{Server: "http://frigate.local:5000", PublicURL: "https://frigate.example.com"},
		Alerts:  models.Alerts{General: models.General{Title: "Frigate Alert", MaxSnapRetry: 1}},
	}
	t.Cleanup(func() {
		TemplateFiles = origTemplates
		config.ConfigData = origConfig
		util.HTTPTimeout, util.HTTPMaxAttempts, util.StatusRetryEnabled = origTimeout, origAttempts, origRetry
	})
}

func gtBEvent() models.Event {
	return models.Event{ID: "evt-1", Camera: "front_door", Label: "person", HasSnapshot: true, HasClip: true, StartTime: 1765879200}
}

var gtBSnapshot = []byte("\xff\xd8\xff\xe0fake-jpeg\xff\xd9")

func gtBServer(t *testing.T, status int, body string) (*httptest.Server, *gtBCaptured) {
	t.Helper()
	cap := &gtBCaptured{status: status, body: body}
	srv := httptest.NewServer(http.HandlerFunc(cap.handler))
	t.Cleanup(srv.Close)
	return srv, cap
}

func TestSendMattermostMock(t *testing.T) {
	gtBSetup(t)
	srv, cap := gtBServer(t, 200, `ok`)
	config.ConfigData.Alerts.Mattermost = []models.Mattermost{{
		Webhook: srv.URL + "/hooks/abc", Channel: "alerts", Username: "frigate", Priority: "important",
		Headers: []map[string]string{{"Authorization": "Bearer mm-token"}},
	}}
	res := SendMattermost(gtBEvent(), notifMeta{name: "mattermost", index: 0})
	if !res.OK {
		t.Fatalf("result = %+v, want success", res)
	}
	req := cap.last(t)
	if req.Method != http.MethodPost || req.Path != "/hooks/abc" {
		t.Errorf("request = %s %s", req.Method, req.Path)
	}
	if got := req.Header.Get("Authorization"); got != "Bearer mm-token" {
		t.Errorf("Authorization = %q", got)
	}
	var payload MattermostPayload
	if err := json.Unmarshal(req.Body, &payload); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(payload.Text, "person") || payload.Channel != "alerts" ||
		payload.Username != "frigate" || payload.Priority.Priority != "important" {
		t.Errorf("payload = %+v", payload)
	}
	if len(payload.Attachments) != 1 ||
		payload.Attachments[0].ImageURL != "https://frigate.example.com/api/events/evt-1/snapshot.jpg" {
		t.Errorf("attachments = %+v, want public snapshot URL", payload.Attachments)
	}
}

func TestSendSignalMock(t *testing.T) {
	gtBSetup(t)
	srv, cap := gtBServer(t, 201, `{"timestamp":1}`)
	config.ConfigData.Alerts.Signal = []models.Signal{{
		Server: srv.URL, Account: "15550001111",
		Recipients: []string{"15550002222", "+15550003333", "group-id"},
	}}
	res := SendSignalMessage(gtBEvent(), bytes.NewReader(gtBSnapshot), notifMeta{name: "signal", index: 0})
	if !res.OK {
		t.Fatalf("result = %+v, want success", res)
	}
	req := cap.last(t)
	if req.Path != "/v2/send" {
		t.Errorf("path = %s, want /v2/send", req.Path)
	}
	var payload SignalPayload
	if err := json.Unmarshal(req.Body, &payload); err != nil {
		t.Fatal(err)
	}
	if payload.Number != "+15550001111" {
		t.Errorf("number = %q, want + prefix added", payload.Number)
	}
	want := []string{"+15550002222", "+15550003333", "group-id"}
	if fmt.Sprint(payload.Recipients) != fmt.Sprint(want) {
		t.Errorf("recipients = %v, want %v", payload.Recipients, want)
	}
	if !strings.Contains(payload.Message, "person") {
		t.Errorf("message = %q", payload.Message)
	}
	if len(payload.Attachments) != 1 {
		t.Fatalf("attachments = %d, want 1", len(payload.Attachments))
	}
	decoded, err := base64.StdEncoding.DecodeString(payload.Attachments[0])
	if err != nil || !bytes.Equal(decoded, gtBSnapshot) {
		t.Errorf("attachment round-trip failed: %v", err)
	}
}

func TestSendAppriseAPIMock(t *testing.T) {
	gtBSetup(t)
	srv, cap := gtBServer(t, 200, `{}`)
	config.ConfigData.Alerts.AppriseAPI = []models.AppriseAPI{{
		Server: srv.URL, Token: "cfg-token",
		Tags: []string{"alerts", "home"}, URLs: []string{"mailto://a@b.c"},
	}}
	res := SendAppriseAPI(gtBEvent(), bytes.NewReader(gtBSnapshot), notifMeta{name: "apprise_api", index: 0})
	if !res.OK {
		t.Fatalf("result = %+v, want success", res)
	}
	req := cap.last(t)
	if req.Path != "/notify/cfg-token" {
		t.Errorf("path = %s, want /notify/cfg-token", req.Path)
	}
	if ct := req.Header.Get("Content-Type"); ct != "application/json" {
		t.Errorf("Content-Type = %q", ct)
	}
	var payload AppriseAPIPayload
	if err := json.Unmarshal(req.Body, &payload); err != nil {
		t.Fatal(err)
	}
	if payload.Title != "Frigate Alert" || !strings.Contains(payload.Body, "person") ||
		payload.Tags != "alerts,home" || payload.URLs != "mailto://a@b.c" {
		t.Errorf("payload = %+v", payload)
	}
	if len(payload.Attachment) != 1 || payload.Attachment[0].Filename != "snapshot.jpg" ||
		payload.Attachment[0].Mimetype != "image/jpeg" {
		t.Fatalf("attachment = %+v", payload.Attachment)
	}
	decoded, err := base64.StdEncoding.DecodeString(payload.Attachment[0].Base64)
	if err != nil || !bytes.Equal(decoded, gtBSnapshot) {
		t.Errorf("attachment round-trip failed: %v", err)
	}

	// A server URL already ending in /notify must not be doubled.
	config.ConfigData.Alerts.AppriseAPI[0].Server = srv.URL + "/notify"
	config.ConfigData.Alerts.AppriseAPI[0].Token = ""
	if res := SendAppriseAPI(gtBEvent(), bytes.NewReader(nil), notifMeta{name: "apprise_api", index: 0}); !res.OK {
		t.Fatalf("second result = %+v", res)
	}
	if got := cap.last(t).Path; got != "/notify" {
		t.Errorf("path = %s, want /notify", got)
	}
}

func TestSendDiscordMockEmbedAndFile(t *testing.T) {
	gtBSetup(t)
	srv, cap := gtBServer(t, 200, `{"id":"123456789012345678"}`)
	webhook := srv.URL + "/api/webhooks/123456789012345678/test-token"
	config.ConfigData.Alerts.Discord = []models.Discord{{Webhook: webhook}}
	res := SendDiscordMessage(gtBEvent(), bytes.NewReader(gtBSnapshot), notifMeta{name: "discord", index: 0})
	if !res.OK {
		t.Fatalf("result = %+v, want success (webhook host must be honoured)", res)
	}
	req := cap.last(t)
	if !strings.HasPrefix(req.Path, "/api/v10/webhooks/123456789012345678/test-token") &&
		!strings.Contains(req.Path, "/webhooks/123456789012345678/test-token") {
		t.Errorf("path = %s, want webhook execute path", req.Path)
	}
	mediaType, params, err := mime.ParseMediaType(req.Header.Get("Content-Type"))
	if err != nil || !strings.HasPrefix(mediaType, "multipart/") {
		t.Fatalf("Content-Type = %q, want multipart for file upload", req.Header.Get("Content-Type"))
	}
	mr := multipart.NewReader(bytes.NewReader(req.Body), params["boundary"])
	var payloadJSON string
	var fileBytes []byte
	for {
		part, err := mr.NextPart()
		if err == io.EOF {
			break
		}
		if err != nil {
			t.Fatal(err)
		}
		data, _ := io.ReadAll(part)
		if part.FormName() == "payload_json" {
			payloadJSON = string(data)
		} else {
			fileBytes = data
			if part.FileName() != "snapshot.jpg" {
				t.Errorf("file part name = %q", part.FileName())
			}
		}
	}
	if !bytes.Equal(fileBytes, gtBSnapshot) {
		t.Error("uploaded file bytes differ from snapshot")
	}
	var payload struct {
		Embeds []struct {
			Title       string `json:"title"`
			Description string `json:"description"`
			Image       struct {
				URL string `json:"url"`
			} `json:"image"`
		} `json:"embeds"`
	}
	if err := json.Unmarshal([]byte(payloadJSON), &payload); err != nil {
		t.Fatalf("payload_json: %v (%s)", err, payloadJSON)
	}
	if len(payload.Embeds) != 1 || !strings.Contains(payload.Embeds[0].Description, "person") ||
		payload.Embeds[0].Image.URL != "attachment://snapshot.jpg" {
		t.Errorf("embed = %+v", payload.Embeds)
	}

	// disable_embed sends plain content instead.
	config.ConfigData.Alerts.Discord[0].DisableEmbed = true
	ev := gtBEvent()
	ev.HasSnapshot = false
	if res := SendDiscordMessage(ev, bytes.NewReader(nil), notifMeta{name: "discord", index: 0}); !res.OK {
		t.Fatalf("disable_embed result = %+v", res)
	}
	if body := string(cap.last(t).Body); !strings.Contains(body, `"content"`) || strings.Contains(body, `"embeds"`) {
		t.Errorf("disable_embed body = %s", body)
	}
}

// gtBMatrixServer is a minimal Matrix homeserver: password login, key
// query, join, media upload and message send, with per-endpoint status
// overrides keyed by path substring.
func gtBMatrixServer(t *testing.T, overrides map[string]int) (*httptest.Server, *gtBCaptured) {
	t.Helper()
	cap := &gtBCaptured{}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		cap.mu.Lock()
		cap.reqs = append(cap.reqs, gtBRequest{r.Method, r.URL.Path, r.Header.Clone(), body})
		cap.mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		for substr, status := range overrides {
			if strings.Contains(r.URL.Path, substr) {
				w.WriteHeader(status)
				io.WriteString(w, `{"errcode":"M_UNKNOWN","error":"mock failure"}`)
				return
			}
		}
		switch {
		case strings.HasSuffix(r.URL.Path, "/login"):
			io.WriteString(w, `{"user_id":"@bot:mock","access_token":"tok123","device_id":"DEV1"}`)
		case strings.HasSuffix(r.URL.Path, "/join"):
			io.WriteString(w, `{"room_id":"!room:mock"}`)
		case strings.Contains(r.URL.Path, "/upload"):
			io.WriteString(w, `{"content_uri":"mxc://mock/abc"}`)
		case strings.Contains(r.URL.Path, "/send/"):
			io.WriteString(w, `{"event_id":"$ev1"}`)
		default:
			io.WriteString(w, `{}`)
		}
	}))
	t.Cleanup(srv.Close)
	return srv, cap
}

func gtBMatrixSetup(t *testing.T, srv *httptest.Server) {
	t.Helper()
	gtBSetup(t)
	t.Chdir(t.TempDir()) // matrix.db is created in the working directory
	config.ConfigData.Alerts.Matrix = []models.Matrix{{
		Server: srv.URL, Username: "bot", Password: "pw", RoomID: "!room:mock",
	}}
}

func TestSendMatrixMock(t *testing.T) {
	srv, cap := gtBMatrixServer(t, nil)
	gtBMatrixSetup(t, srv)
	res := SendMatrix(gtBEvent(), bytes.NewReader(gtBSnapshot), notifMeta{name: "matrix", index: 0})
	if !res.OK {
		t.Fatalf("result = %+v, want success", res)
	}
	reqs := cap.all()
	var sawLogin, sawJoin, sawUpload bool
	var sends []gtBRequest
	for _, r := range reqs {
		switch {
		case strings.HasSuffix(r.Path, "/login"):
			sawLogin = true
			if !strings.Contains(string(r.Body), `"m.login.password"`) {
				t.Errorf("login body = %s", r.Body)
			}
		case strings.HasSuffix(r.Path, "/join"):
			sawJoin = true
		case strings.Contains(r.Path, "/upload"):
			sawUpload = true
			if !bytes.Equal(r.Body, gtBSnapshot) {
				t.Error("upload body differs from snapshot")
			}
		case strings.Contains(r.Path, "/send/"):
			sends = append(sends, r)
		}
		if !strings.HasSuffix(r.Path, "/login") && r.Header.Get("Authorization") != "Bearer tok123" {
			t.Errorf("%s Authorization = %q", r.Path, r.Header.Get("Authorization"))
		}
	}
	if !sawLogin || !sawJoin || !sawUpload || len(sends) != 2 {
		t.Fatalf("login=%v join=%v upload=%v sends=%d", sawLogin, sawJoin, sawUpload, len(sends))
	}
	var image, text map[string]any
	if err := json.Unmarshal(sends[0].Body, &image); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(sends[1].Body, &text); err != nil {
		t.Fatal(err)
	}
	if image["msgtype"] != "m.image" || image["url"] != "mxc://mock/abc" {
		t.Errorf("image event = %v", image)
	}
	if text["msgtype"] != "m.text" || text["format"] != "org.matrix.custom.html" {
		t.Errorf("text event = %v", text)
	}
	if body, _ := text["body"].(string); !strings.Contains(body, "person") {
		t.Errorf("text body = %q, want non-empty plain-text fallback", body)
	}
	if fb, _ := text["formatted_body"].(string); !strings.Contains(fb, "<b>person</b>") {
		t.Errorf("formatted_body = %q", fb)
	}
}

func TestSendMatrixUploadFailureFailsDelivery(t *testing.T) {
	srv, cap := gtBMatrixServer(t, map[string]int{"/upload": 500})
	gtBMatrixSetup(t, srv)
	res := SendMatrix(gtBEvent(), bytes.NewReader(gtBSnapshot), notifMeta{name: "matrix", index: 0})
	if res.OK {
		t.Fatal("upload 500 reported as success")
	}
	if res.Class.HTTPStatus != 500 || !res.Class.Retryable {
		t.Errorf("class = %+v, want http 500 retryable", res.Class)
	}
	for _, r := range cap.all() {
		if strings.Contains(r.Path, "/send/") {
			t.Errorf("message sent despite failed upload: %s %s", r.Path, r.Body)
		}
	}
}

func TestSendMatrixLoginFailureClassified(t *testing.T) {
	srv, _ := gtBMatrixServer(t, map[string]int{"/login": 403})
	gtBMatrixSetup(t, srv)
	res := SendMatrix(gtBEvent(), bytes.NewReader(nil), notifMeta{name: "matrix", index: 0})
	if res.OK {
		t.Fatal("login 403 reported as success")
	}
	if res.Class.HTTPStatus != 403 || res.Class.Retryable {
		t.Errorf("class = %+v, want http 403 non-retryable", res.Class)
	}
}

// --- fake SMTP server ---

type gtBSMTPServer struct {
	ln       net.Listener
	mu       sync.Mutex
	commands []string
	data     string
	rcptCode int
}

func gtBStartSMTP(t *testing.T, rcptCode int) *gtBSMTPServer {
	t.Helper()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	s := &gtBSMTPServer{ln: ln, rcptCode: rcptCode}
	t.Cleanup(func() { ln.Close() })
	go func() {
		for {
			conn, err := ln.Accept()
			if err != nil {
				return
			}
			go s.handle(conn)
		}
	}()
	return s
}

func (s *gtBSMTPServer) port() int { return s.ln.Addr().(*net.TCPAddr).Port }

func (s *gtBSMTPServer) handle(conn net.Conn) {
	defer conn.Close()
	r := bufio.NewReader(conn)
	fmt.Fprintf(conn, "220 mock ESMTP\r\n")
	inData := false
	var data strings.Builder
	for {
		line, err := r.ReadString('\n')
		if err != nil {
			return
		}
		trimmed := strings.TrimRight(line, "\r\n")
		if inData {
			if trimmed == "." {
				inData = false
				s.mu.Lock()
				s.data = data.String()
				s.mu.Unlock()
				fmt.Fprintf(conn, "250 queued\r\n")
				continue
			}
			data.WriteString(line)
			continue
		}
		s.mu.Lock()
		s.commands = append(s.commands, trimmed)
		s.mu.Unlock()
		upper := strings.ToUpper(trimmed)
		switch {
		case strings.HasPrefix(upper, "EHLO"), strings.HasPrefix(upper, "HELO"):
			fmt.Fprintf(conn, "250-mock\r\n250-AUTH PLAIN LOGIN\r\n250 8BITMIME\r\n")
		case strings.HasPrefix(upper, "AUTH PLAIN"):
			fmt.Fprintf(conn, "235 authenticated\r\n")
		case strings.HasPrefix(upper, "AUTH LOGIN"):
			fmt.Fprintf(conn, "334 VXNlcm5hbWU6\r\n")
			r.ReadString('\n')
			fmt.Fprintf(conn, "334 UGFzc3dvcmQ6\r\n")
			r.ReadString('\n')
			fmt.Fprintf(conn, "235 authenticated\r\n")
		case strings.HasPrefix(upper, "MAIL FROM"):
			fmt.Fprintf(conn, "250 ok\r\n")
		case strings.HasPrefix(upper, "RCPT TO"):
			if s.rcptCode != 0 && s.rcptCode != 250 {
				fmt.Fprintf(conn, "%d rejected\r\n", s.rcptCode)
			} else {
				fmt.Fprintf(conn, "250 ok\r\n")
			}
		case upper == "DATA":
			inData = true
			fmt.Fprintf(conn, "354 go ahead\r\n")
		case upper == "QUIT":
			fmt.Fprintf(conn, "221 bye\r\n")
			return
		default:
			fmt.Fprintf(conn, "250 ok\r\n")
		}
	}
}

func TestSendSMTPMock(t *testing.T) {
	gtBSetup(t)
	smtpSrv := gtBStartSMTP(t, 250)
	config.ConfigData.Alerts.SMTP = []models.SMTP{{
		Server: "127.0.0.1", Port: smtpSrv.port(), TLS: false,
		AuthType: "plain-noenc", User: "alerts@example.com", Password: "secret",
		From: "alerts@example.com", Recipient: "user@example.com, second@example.com",
		Thread: "day",
	}}
	res := SendSMTP(gtBEvent(), bytes.NewReader(gtBSnapshot), notifMeta{name: "smtp", index: 0})
	if !res.OK {
		t.Fatalf("result = %+v, want success", res)
	}
	smtpSrv.mu.Lock()
	defer smtpSrv.mu.Unlock()
	joined := strings.Join(smtpSrv.commands, "\n")
	for _, want := range []string{"AUTH PLAIN", "MAIL FROM:<alerts@example.com>",
		"RCPT TO:<user@example.com>", "RCPT TO:<second@example.com>", "DATA"} {
		if !strings.Contains(joined, want) {
			t.Errorf("SMTP commands missing %q:\n%s", want, joined)
		}
	}
	for _, want := range []string{"Subject: Frigate Alert", "snapshot.jpg", "<b>person</b>"} {
		if !strings.Contains(smtpSrv.data, want) {
			t.Errorf("message data missing %q", want)
		}
	}
	// The attachment must be the snapshot, base64-encoded in the MIME body.
	if !strings.Contains(smtpSrv.data, base64.StdEncoding.EncodeToString(gtBSnapshot)[:16]) {
		t.Error("attachment base64 not found in message data")
	}
}

func TestSendSMTPRecipientRejected(t *testing.T) {
	gtBSetup(t)
	smtpSrv := gtBStartSMTP(t, 550)
	config.ConfigData.Alerts.SMTP = []models.SMTP{{
		Server: "127.0.0.1", Port: smtpSrv.port(), TLS: false,
		From: "alerts@example.com", Recipient: "user@example.com",
	}}
	res := SendSMTP(gtBEvent(), bytes.NewReader(nil), notifMeta{name: "smtp", index: 0})
	if res.OK {
		t.Fatal("RCPT 550 reported as success")
	}
	// SMTP failures carry no HTTP class; the queue excludes SMTP by
	// design and standby rerouting keys off the failure itself.
	if res.Class.Retryable {
		t.Errorf("class = %+v, SMTP must not be queue-retryable", res.Class)
	}
}

// --- error classification across the HTTP channels ---

type gtBChannelCase struct {
	name string
	send func(srvURL string) DeliveryResult
}

func gtBHTTPChannels() []gtBChannelCase {
	return []gtBChannelCase{
		{"mattermost", func(u string) DeliveryResult {
			config.ConfigData.Alerts.Mattermost = []models.Mattermost{{Webhook: u + "/hooks/x"}}
			return SendMattermost(gtBEvent(), notifMeta{name: "mattermost", index: 0})
		}},
		{"signal", func(u string) DeliveryResult {
			config.ConfigData.Alerts.Signal = []models.Signal{{Server: u, Account: "+15550001111", Recipients: []string{"+15550002222"}}}
			return SendSignalMessage(gtBEvent(), bytes.NewReader(nil), notifMeta{name: "signal", index: 0})
		}},
		{"apprise_api", func(u string) DeliveryResult {
			config.ConfigData.Alerts.AppriseAPI = []models.AppriseAPI{{Server: u}}
			return SendAppriseAPI(gtBEvent(), bytes.NewReader(nil), notifMeta{name: "apprise_api", index: 0})
		}},
		{"discord", func(u string) DeliveryResult {
			config.ConfigData.Alerts.Discord = []models.Discord{{Webhook: u + "/api/webhooks/123456789012345678/tok"}}
			ev := gtBEvent()
			ev.HasSnapshot = false
			return SendDiscordMessage(ev, bytes.NewReader(nil), notifMeta{name: "discord", index: 0})
		}},
		{"gotify", func(u string) DeliveryResult {
			config.ConfigData.Alerts.Gotify = []models.Gotify{{Server: u, Token: "tok"}}
			ev := gtBEvent()
			ev.HasSnapshot = false
			return SendGotifyPush(ev, notifMeta{name: "gotify", index: 0})
		}},
		{"ntfy", func(u string) DeliveryResult {
			config.ConfigData.Alerts.Ntfy = []models.Ntfy{{Server: u, Topic: "alerts"}}
			ev := gtBEvent()
			ev.HasSnapshot = false
			return SendNtfyPush(ev, bytes.NewReader(nil), notifMeta{name: "ntfy", index: 0})
		}},
		{"pushover", func(u string) DeliveryResult {
			old := pushoverAPIEndpoint
			pushoverAPIEndpoint = u
			defer func() { pushoverAPIEndpoint = old }()
			config.ConfigData.Alerts.Pushover = []models.Pushover{{Token: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", Userkey: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}
			ev := gtBEvent()
			ev.HasSnapshot = false
			ev.Extra.EventLink = "https://frigate.example.com/api/events/evt-1/clip.mp4"
			return SendPushoverMessage(ev, bytes.NewReader(nil), notifMeta{name: "pushover", index: 0})
		}},
	}
}

func TestChannelErrorClassification(t *testing.T) {
	statuses := []struct {
		code      int
		retryable bool
	}{
		{400, false}, {401, false}, {429, true}, {500, true}, {503, true},
	}
	for _, ch := range gtBHTTPChannels() {
		for _, st := range statuses {
			t.Run(ch.name+"/"+strconv.Itoa(st.code), func(t *testing.T) {
				gtBSetup(t)
				body := `{"error":"mock"}`
				if ch.name == "discord" && st.code == 429 {
					// disgo retries 429 honouring retry_after; keep it tiny.
					body = `{"message":"rate limited","retry_after":0.01,"global":false}`
				}
				srv, cap := gtBServer(t, st.code, body)
				res := ch.send(srv.URL)
				if res.OK {
					t.Fatalf("HTTP %d reported as success", st.code)
				}
				if res.Class.Category != util.ErrCategoryHTTP || res.Class.HTTPStatus != st.code {
					t.Errorf("class = %+v, want http_%d", res.Class, st.code)
				}
				if res.Class.Retryable != st.retryable {
					t.Errorf("retryable = %v, want %v", res.Class.Retryable, st.retryable)
				}
				if st.code == 429 && ch.name != "discord" && res.Class.RetryAfter != 7*time.Second {
					t.Errorf("RetryAfter = %v, want 7s from header", res.Class.RetryAfter)
				}
				if ch.name == "discord" && st.code == 429 && len(cap.all()) < 2 {
					t.Errorf("discord 429 hits = %d, want disgo in-client retry", len(cap.all()))
				}
			})
		}
		t.Run(ch.name+"/network", func(t *testing.T) {
			gtBSetup(t)
			srv, _ := gtBServer(t, 200, `{}`)
			url := srv.URL
			srv.Close() // connection refused from here on
			res := ch.send(url)
			if res.OK {
				t.Fatal("connection refused reported as success")
			}
			if !res.Class.Retryable {
				t.Errorf("class = %+v, want retryable transport failure", res.Class)
			}
		})
	}
}

func TestChannelTimeoutClassification(t *testing.T) {
	// util-based channels honour util.HTTPTimeout; Discord (20s fixed)
	// and Matrix (180s library default) are excluded here and noted in
	// the report instead of stalling the suite.
	for _, ch := range gtBHTTPChannels() {
		if ch.name == "discord" {
			continue
		}
		t.Run(ch.name, func(t *testing.T) {
			gtBSetup(t)
			util.HTTPTimeout = 1
			cap := &gtBCaptured{status: 200, body: `{}`, delay: 1500 * time.Millisecond}
			srv := httptest.NewServer(http.HandlerFunc(cap.handler))
			defer srv.Close()
			start := time.Now()
			res := ch.send(srv.URL)
			if res.OK {
				t.Fatal("timed-out delivery reported as success")
			}
			if time.Since(start) > 2500*time.Millisecond {
				t.Errorf("took %v, want ~1s timeout", time.Since(start))
			}
			if !res.Class.Retryable {
				t.Errorf("class = %+v, want retryable timeout", res.Class)
			}
		})
	}
}

// --- standby reroute / redelivery-queue behaviour with real senders ---

func gtBStandbyWebhook(t *testing.T, status int) *gtBCaptured {
	t.Helper()
	srv, cap := gtBServer(t, status, `{}`)
	config.ConfigData.Alerts.Webhook = []models.Webhook{{
		AlertCommon: models.AlertCommon{Enabled: false}, // standby-only
		Server:      srv.URL, Method: "POST",
	}}
	origStatus := config.Internal.Status.Notifications.Webhook
	config.Internal.Status.Notifications.Webhook = make([]models.NotifierStatus, 1)
	t.Cleanup(func() { config.Internal.Status.Notifications.Webhook = origStatus })
	return cap
}

func TestChannelFailureReroutesToStandbyAndSkipsQueue(t *testing.T) {
	queueTestSetup(t, true)
	gtBSetup(t)
	// queueTestSetup saved/restores config itself; re-enable retry after gtBSetup reset it.
	config.ConfigData.Alerts.General.DeliveryRetry = models.DeliveryRetry{
		Enabled: models.BoolPtr(true), MaxAgeHours: models.IntPtr(6), MaxEntries: models.IntPtr(100),
	}
	srv, _ := gtBServer(t, 503, `{"error":"down"}`)
	config.ConfigData.Alerts.Mattermost = []models.Mattermost{{Webhook: srv.URL + "/hooks/x"}}
	standby := gtBStandbyWebhook(t, 200)
	senders := []alertSender{{
		name: "mattermost", index: 0, enabled: true,
		fallback: &models.FallbackTarget{Provider: "webhook", Index: models.IntPtr(0)},
		send: func(ev models.Event, snap []byte) DeliveryResult {
			return SendMattermost(ev, notifMeta{name: "mattermost", index: 0})
		},
	}}
	qctx := queueContext{kind: queueKindAlert, eligible: true, allowFallback: true, parentID: "p1"}
	results := deliverAndQueue(senders, gtBEvent(), gtBSnapshot, qctx)
	if len(results) != 2 || results[0].Status != DeliveryFailed || results[1].Status != DeliverySent {
		t.Fatalf("results = %+v, want failed primary + sent standby", results)
	}
	if results[1].FallbackFrom != "mattermost#0" || len(standby.all()) != 1 {
		t.Errorf("standby delivery = %+v hits=%d", results[1], len(standby.all()))
	}
	if results[0].Queued || queueLen() != 0 {
		t.Error("rescued primary must not enter the redelivery queue")
	}
}

func TestChannelRetryableFailureQueuesWithoutStandby(t *testing.T) {
	queueTestSetup(t, true)
	gtBSetup(t)
	config.ConfigData.Alerts.General.DeliveryRetry = models.DeliveryRetry{
		Enabled: models.BoolPtr(true), MaxAgeHours: models.IntPtr(6), MaxEntries: models.IntPtr(100),
	}
	srv, _ := gtBServer(t, 503, `{"error":"down"}`)
	config.ConfigData.Alerts.Signal = []models.Signal{{Server: srv.URL, Account: "+15550001111", Recipients: []string{"+15550002222"}}}
	senders := []alertSender{{
		name: "signal", index: 0, enabled: true,
		send: func(ev models.Event, snap []byte) DeliveryResult {
			return SendSignalMessage(ev, bytes.NewReader(snap), notifMeta{name: "signal", index: 0})
		},
	}}
	qctx := queueContext{kind: queueKindAlert, eligible: true, allowFallback: true, parentID: "p2"}
	results := deliverAndQueue(senders, gtBEvent(), gtBSnapshot, qctx)
	if len(results) != 1 || results[0].Status != DeliveryFailed || !results[0].Queued {
		t.Fatalf("results = %+v, want failed + queued", results)
	}
	if queueLen() != 1 {
		t.Fatalf("queue len = %d, want 1", queueLen())
	}
}

func TestChannelPermanentFailureDoesNotQueue(t *testing.T) {
	queueTestSetup(t, true)
	gtBSetup(t)
	config.ConfigData.Alerts.General.DeliveryRetry = models.DeliveryRetry{
		Enabled: models.BoolPtr(true), MaxAgeHours: models.IntPtr(6), MaxEntries: models.IntPtr(100),
	}
	srv, _ := gtBServer(t, 401, `{"error":"bad token"}`)
	config.ConfigData.Alerts.AppriseAPI = []models.AppriseAPI{{Server: srv.URL}}
	senders := []alertSender{{
		name: "apprise_api", index: 0, enabled: true,
		send: func(ev models.Event, snap []byte) DeliveryResult {
			return SendAppriseAPI(ev, bytes.NewReader(snap), notifMeta{name: "apprise_api", index: 0})
		},
	}}
	qctx := queueContext{kind: queueKindAlert, eligible: true, allowFallback: true, parentID: "p3"}
	results := deliverAndQueue(senders, gtBEvent(), gtBSnapshot, qctx)
	if len(results) != 1 || results[0].Status != DeliveryFailed || results[0].Queued {
		t.Fatalf("results = %+v, want failed + not queued", results)
	}
	if queueLen() != 0 {
		t.Fatalf("queue len = %d, want 0 for permanent failure", queueLen())
	}
}
