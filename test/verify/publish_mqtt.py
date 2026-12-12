#!/usr/bin/env python3
"""Publish the two MQTT messages for the walk-through:
1. frigate/reviews type=new  -> initial alert
2. frigate/reviews type=genai -> GenAI update (caption edit path)
"""
import json
import sys
import time

import paho.mqtt.client as mqtt

REVIEW = {
    "id": "rev-verify-1",
    "camera": "front_door",
    "start_time": 1763790000.0,
    "end_time": 1763790010.0,
    "severity": "alert",
    "thumb_path": "",
    "data": {
        "detections": ["evt-verify-1"],
        "objects": ["person"],
        "sub_labels": [],
        "zones": [],
        "audio": [],
    },
}

GENAI = dict(REVIEW)
GENAI["data"] = dict(REVIEW["data"])
GENAI["data"]["metadata"] = {
    "title": "有人在门口",
    "shortSummary": "门口站着一个人，正在按门铃。",
    "scene": "前门",
    "confidence": 0.9,
    "potential_threat_level": 1,
    "other_concerns": [],
    "observations": ["一个人站在门口"],
    "time": "15:30",
}

GENAI2 = dict(GENAI)
GENAI2["data"] = dict(GENAI["data"])
GENAI2["data"]["metadata"] = dict(GENAI["data"]["metadata"])
GENAI2["data"]["metadata"].update({
    "title": "有人在撬门",
    "shortSummary": "门口站着一个人，正在撬门。",
    "potential_threat_level": 2,
    "observations": ["一个人站在门口，正在撬门"],
})

client = mqtt.Client(mqtt.CallbackAPIVersion.VERSION2)
client.connect("127.0.0.1", 1883, 60)
client.loop_start()

which = sys.argv[1]
TRIGGERS = {
    # Semantic triggers for the WS-C phase: a claiming rule exists for
    # delivery_person at min score 0.7.
    "trigger": {"name": "delivery_person", "camera": "front_door",
                "event_id": "evt-verify-1", "type": "semantic", "score": 0.9},
    "trigger-unknown": {"name": "package_left", "camera": "front_door",
                        "event_id": "evt-verify-2", "type": "semantic", "score": 0.95},
    "trigger-low": {"name": "delivery_person", "camera": "front_door",
                    "event_id": "evt-verify-3", "type": "semantic", "score": 0.4},
}
if which in TRIGGERS:
    client.publish("frigate/triggers", json.dumps(TRIGGERS[which]))
elif which in ("new2", "new3", "new4", "new5"):
    # Fresh review/detection ids: the zone cache and already-notified
    # tracking key on them, so ledger suppression scenarios need new ones.
    n = which[-1]
    review = dict(REVIEW)
    review["id"] = f"rev-verify-{n}"
    review["data"] = dict(REVIEW["data"])
    review["data"]["detections"] = [f"evt-verify-{n}"]
    client.publish("frigate/reviews", json.dumps({"type": "new", "after": review}))
elif which == "feedback":
    # Twelve fresh front_door/person reviews for the feedback phase:
    # enough sent volume for a proposal (sent >= 10) once 9 are marked
    # false_alarm through the console API.
    for i in range(12):
        review = dict(REVIEW)
        review["id"] = f"rev-fb-{i}"
        review["data"] = dict(REVIEW["data"])
        review["data"]["detections"] = [f"evt-fb-{i}"]
        review["data"]["zones"] = ["porch"]
        client.publish("frigate/reviews", json.dumps({"type": "new", "after": review}))
        time.sleep(0.3)
elif which == "new":
    client.publish("frigate/reviews", json.dumps({"type": "new", "after": REVIEW}))
elif which == "genai":
    client.publish("frigate/reviews", json.dumps({"type": "genai", "after": GENAI}))
elif which == "genai2":
    # GenAI update with threat level 2 (Critical) for the same review:
    # the vehicle for the phase 5 escalation check.
    client.publish("frigate/reviews", json.dumps({"type": "genai", "after": GENAI2}))
elif which.startswith("profile-state-"):
    # Retained Frigate profile state (WS-D1), as Frigate publishes it.
    client.publish("frigate/profile/state", which[len("profile-state-"):],
                   qos=1, retain=True)
elif which in ("classification-open", "classification-closed"):
    client.publish("frigate/front_door/classification/gate",
                   which.rsplit("-", 1)[1])
elif which in ("audio-smoke-on", "audio-smoke-off", "audio-speech-on"):
    _, typ, state = which.split("-")
    client.publish(f"frigate/front_door/audio/{typ}_alarm" if typ == "smoke"
                   else f"frigate/front_door/audio/{typ}", state.upper())
elif which == "signal-review":
    review = dict(REVIEW)
    review["id"] = "rev-sig-1"
    review["data"] = dict(REVIEW["data"])
    review["data"]["detections"] = ["evt-sig-1"]
    client.publish("frigate/reviews", json.dumps({"type": "new", "after": review}))
elif which == "tracked-face":
    client.publish("frigate/tracked_object_update", json.dumps({
        "id": "evt-sig-1", "camera": "front_door", "label": "person",
        "type": "face", "name": "alice", "score": 0.93}))
else:
    raise SystemExit(f"unknown message: {which}")
time.sleep(1)
client.loop_stop()
client.disconnect()
print(f"published {which}")
