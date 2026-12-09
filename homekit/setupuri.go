package homekit

import (
	"fmt"
	"strconv"
	"strings"
)

// Setup URI (X-HM://) encoding for the Home app QR code.
//
// Bit layout (HAP spec, Setup URI payload; verified against the
// freeCodeCamp "How to Build a Smart HomeKit Virtual Light in Go" walk
// through of brutella/hap):
//   - bits 0-26:  setup code (PIN) as an integer
//   - bits 28-31: flags; 2 = IP transport supported
//   - bits 32-39: accessory category; 2 = bridge
// The 40-bit payload is base36-encoded (digits 0-9A-Z), zero-padded to 9
// characters, and prefixed with "X-HM://", followed by the 4-char SetupId.

const base36Digits = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"

// accessory category for a bridge.
const categoryBridge = 2

// SetupURI builds the X-HM:// URI for a bridge with the given SetupId and
// PIN (8 digits, dashes optional).
func SetupURI(setupID, pin string) string {
	pinInt, _ := strconv.ParseUint(strings.ReplaceAll(pin, "-", ""), 10, 64)
	payload := (uint64(categoryBridge) << 32) | (2 << 28) | (pinInt & 0x7FFFFFF)
	return "X-HM://" + base36Encode(payload, 9) + setupID
}

func base36Encode(n uint64, width int) string {
	if n == 0 {
		return strings.Repeat("0", width)
	}
	var sb strings.Builder
	for n > 0 {
		sb.WriteByte(base36Digits[n%36])
		n /= 36
	}
	// Reverse.
	runes := []rune(sb.String())
	for i, j := 0, len(runes)-1; i < j; i, j = i+1, j-1 {
		runes[i], runes[j] = runes[j], runes[i]
	}
	s := string(runes)
	if len(s) < width {
		s = strings.Repeat("0", width-len(s)) + s
	}
	return s
}

// FormatPIN renders an 8-digit PIN as XXX-XX-XXX, the form the Home app
// accepts for manual entry.
func FormatPIN(pin string) string {
	pin = strings.ReplaceAll(pin, "-", "")
	if len(pin) != 8 {
		return pin
	}
	return fmt.Sprintf("%s-%s-%s", pin[0:3], pin[3:5], pin[5:8])
}
