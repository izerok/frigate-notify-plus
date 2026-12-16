package apiv1

import (
	"context"

	"github.com/danielgtaylor/huma/v2"
	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

// Delivery-queue and heartbeat endpoints (r15 W1 backend for the W2
// console cards). Neither response ever carries a target URL or a
// rendered payload: queue entries show provider, timing and the
// classified failure; the monitor status shows timing and category.

type DeliveryQueueOutput struct {
	Body struct {
		Queue notifier.DeliveryQueueSnapshot `json:"delivery_queue"`
	}
}

// GetDeliveryQueue returns the opt-in redelivery queue: whether it
// is enabled, how many alerts are waiting, and per-entry provider /
// attempts / next attempt / expiry / last classified failure.
func GetDeliveryQueue(ctx context.Context, input *struct{}) (*DeliveryQueueOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/delivery_queue").
		Str("method", "GET").
		Msg("Received API request")
	resp := &DeliveryQueueOutput{}
	resp.Body.Queue = notifier.GetDeliveryQueueSnapshot()
	return resp, nil
}

type MonitorTestOutput struct {
	Body struct {
		Monitor models.MonitorStatus `json:"monitor"`
		OK      bool                 `json:"ok"`
	}
}

// PostMonitorTest pings the saved monitor URL once for the console
// test button. It accepts no URL in the request — only the
// configured check-in address is ever pinged, so the endpoint
// cannot be used as an SSRF probe.
func PostMonitorTest(ctx context.Context, input *struct{}) (*MonitorTestOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/monitor/test").
		Str("method", "POST").
		Msg("Received API request")
	status, err := notifier.TestMonitorPing()
	if err != nil {
		return nil, huma.Error400BadRequest(err.Error())
	}
	resp := &MonitorTestOutput{}
	resp.Body.Monitor = status
	resp.Body.OK = status.ConsecutiveFailures == 0 && !status.LastOK.IsZero()
	return resp, nil
}
