package notifier

import (
	"context"
	"fmt"
	"io"
	"net/url"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/disgoorg/disgo/discord"
	"github.com/disgoorg/disgo/rest"
	"github.com/disgoorg/disgo/webhook"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util/proxyx"
)

// SendDiscordMessage pushes alert message to Discord via webhook
func SendDiscordMessage(event models.Event, snapshot io.Reader, provider notifMeta) DeliveryResult {
	profile := config.ConfigData.Alerts.Discord[provider.index]

	var err error
	var message string
	// Build notification
	if profile.Template != "" {
		message = renderMessage(profile.Template, event, "message", "Discord")
	} else {
		message = renderMessage("markdown", event, "message", "Discord")
	}

	// Connect to Discord with a proxy-aware HTTP client. An empty setting
	// keeps the environment's proxy behaviour (what the library default
	// does), a URL routes the delivery through it, and "direct" really
	// disables proxies; gating on Configured would leave "direct" profiles
	// on the library client, which still honours HTTP(S)_PROXY.
	restOpts := []rest.ConfigOpt{rest.WithHTTPClient(proxyx.Client(profile.Proxy, 20*time.Second, false))}
	// disgo's REST client defaults to discord.com regardless of the
	// webhook URL's host, which silently ignores Discord-compatible
	// webhook endpoints (and makes the send path untestable against a
	// local receiver). Derive the API base from the webhook URL; for a
	// genuine discord.com webhook this is identical to the default.
	if u, perr := url.Parse(profile.Webhook); perr == nil && u.Scheme != "" && u.Host != "" {
		restOpts = append(restOpts, rest.WithURL(u.Scheme+"://"+u.Host+"/api/"))
	}
	client, err := webhook.NewWithURL(profile.Webhook,
		webhook.WithRestClientConfigOpts(restOpts...))
	if err != nil {
		log.Warn().
			Str("event_id", event.ID).
			Str("provider", "Discord").
			Int("provider_id", provider.index).
			Err(err).
			Msg("Unable to send alert")
		return deliveryFailureErr(err)
	}
	defer client.Close(context.TODO())

	var title string
	if profile.Title != "" {
		title = renderMessage(profile.Title, event, "title", "discord")
	} else {
		title = renderMessage(config.ConfigData.Alerts.General.Title, event, "title", "discord")
	}

	title = fmt.Sprintf("**%v**\n\n", title)
	message = title + message

	// Send alert & attach snapshot if one was saved
	var msg *discord.Message
	if event.HasSnapshot {
		image := discord.NewFile("snapshot.jpg", "", snapshot)
		if profile.DisableEmbed {
			msg, err = client.CreateMessage(discord.NewWebhookMessageCreateBuilder().SetContent(message).SetFiles(image).Build())
		} else {
			embed := discord.NewEmbedBuilder().SetDescription(message).SetTitle(title).SetImage("attachment://snapshot.jpg").SetColor(5793266).Build()
			msg, err = client.CreateMessage(discord.NewWebhookMessageCreateBuilder().SetEmbeds(embed).SetFiles(image).Build())
		}
		log.Trace().
			Str("event_id", event.ID).
			Int("provider_id", provider.index).
			Interface("payload", msg).
			Msg("Send Discord Alert")
	} else {
		if profile.DisableEmbed {
			msg, err = client.CreateMessage(discord.NewWebhookMessageCreateBuilder().SetContent(message).Build())
		} else {
			embed := discord.NewEmbedBuilder().SetDescription(message).SetTitle(title).SetColor(5793266).Build()
			msg, err = client.CreateMessage(discord.NewWebhookMessageCreateBuilder().SetEmbeds(embed).Build())
		}
		log.Trace().
			Str("event_id", event.ID).
			Int("provider_id", provider.index).
			Interface("payload", msg).
			Msg("Send Discord Alert")
	}
	if err != nil {
		log.Warn().
			Str("event_id", event.ID).
			Str("provider", "Discord").
			Int("provider_id", provider.index).
			Err(err).
			Msg("Unable to send alert")
		return deliveryFailureErr(err)
	}
	log.Info().
		Str("event_id", event.ID).
		Str("provider", "Discord").
		Int("provider_id", provider.index).
		Msg("Alert sent")
	return deliverySuccess()
}
