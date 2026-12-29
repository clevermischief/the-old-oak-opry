# listening-reports (proposed)

**Proposed.** Answered by an initial service implementation; becomes major 1 once a caller has also been built and verified against it.

A catalog service whose titles are also heard elsewhere (a copy on a portable player or offline device) is told what was heard, so the place the audio came from can keep its own stats, positions and yearly summaries. It is answered beside `media-catalog` on the same base.

## Connection and grant

The connection lists profile `listening-reports`; grant `listening`. A person allows it on the service, off until they do.

## A report

```
POST {base}/items/{id}/listening
```

```json
{
  "id": "rep-2026-12-05-0001",
  "listener": "listener-1",
  "started_at": "2026-12-05T18:02:11Z",
  "ended_at": "2026-12-05T18:31:40Z",
  "from_seconds": 1520.0,
  "to_seconds": 3289.5,
  "heard_seconds": 1769.5,
  "finished_parts": [3, 4],
  "finished": false,
  "inferred": false
}
```

- `id` is the caller's, 1 to 128 safe characters. Sending the same `id` again answers 200 and does nothing, so a caller may retry freely.
- `listener` is one of the title's listener ids; required when the title lists any.
- `started_at` and `ended_at` are UTC, written `YYYY-MM-DDTHH:MM:SSZ`; a fraction of a second may follow the seconds.
- Positions are on the title's timeline in seconds (`start_seconds` of a file in `media-catalog`'s `files` plus the time within it). `heard_seconds` is time heard at normal speed; it may be less than `to_seconds - from_seconds` after a skip.
- `finished_parts` are the part numbers heard to their end in this stretch; `finished` says the whole title was.
- `inferred` is true when the caller did not see this stretch played but judges it was heard, for example chapters passed while a device was out of reach. A service may record it as listening or leave it out; it is never a reason to move a position back.
- A caller sends one report per stretch of listening (a start to a pause, a stop or a gap), and may send long stretches in several reports.

A new report answers `202 {"accepted": true}`. What the service records, and whether it moves a saved position, is its own rule; it should never move a position back past a newer one it already has.

## Refusals

As in `media-catalog`, plus 409 `listener_unavailable` for a listener the title does not list (or for a title that lists none, when the service has nowhere to record its listening), and 400 `invalid` for times out of order or positions outside the title.
