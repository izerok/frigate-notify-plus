# Ask the notifications

Ask is reachable from Overview (next to Recent notifications) and from the Delivery ledger page. Preset questions ("Why was nothing sent last night?", "How many were held back today?", "Recent failures") run the structured query in one tap — on mobile Ask no longer auto-opens the soft keyboard. It returns structured facts and evidence entries first (deterministic, always returned), with an optional manually triggered GenAI answer grounded only in those entries and labelled as such. GenAI failures degrade to the structured result with an error code. GenAI mode is rate-limited to 10 asks/minute per IP; only retained ledger entries are visible.

API: `POST /api/v1/ask` (see [API](api.md)).
