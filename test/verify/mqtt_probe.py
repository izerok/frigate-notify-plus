#!/usr/bin/env python3
"""Minimal MQTT probe for the controls phase of check.sh.

Usage:
  mqtt_probe.py sub <topic> [timeout_s]   subscribe, print the first payload
                                          (retained messages arrive at once),
                                          exit 1 on timeout (nothing retained)
  mqtt_probe.py pub <topic> <payload>     publish one non-retained message
"""
import sys
import time

import paho.mqtt.client as mqtt

received = []


def on_message(client, userdata, msg):
    received.append(msg.payload.decode("utf-8", "replace"))


def main():
    mode = sys.argv[1]
    topic = sys.argv[2]
    client = mqtt.Client(mqtt.CallbackAPIVersion.VERSION2)
    if mode == "sub":
        timeout = float(sys.argv[3]) if len(sys.argv) > 3 else 10
        client.on_message = on_message
        client.connect("127.0.0.1", 1883, 60)
        client.subscribe(topic, 1)
        client.loop_start()
        deadline = time.time() + timeout
        while time.time() < deadline and not received:
            time.sleep(0.2)
        client.loop_stop()
        client.disconnect()
        if not received:
            print("TIMEOUT")
            return 1
        print(received[0])
        return 0
    if mode == "pub":
        payload = sys.argv[3]
        client.connect("127.0.0.1", 1883, 60)
        client.loop_start()
        client.publish(topic, payload, qos=1, retain=False)
        time.sleep(1)
        client.loop_stop()
        client.disconnect()
        print(f"published {payload} to {topic}")
        return 0
    raise SystemExit(f"unknown mode: {mode}")


if __name__ == "__main__":
    sys.exit(main())
