# playback-sessions

A catalog service that can say what is playing answers this profile beside `media-catalog`.

**Fixed, major 1:** the read. [`v1.md`](v1.md) defines `GET {base}/sessions`, the session shape, and its worked exchanges.

**Proposed, and answered by a first service:** the features `rate` and `transport`, below. A service offers them; no caller has been built against them yet. Each is fixed once one has.

**Still proposed:** other commands, such as a jump to a time or a shuffle mode. Nothing implements them yet, and nothing about them is fixed.

What is settled for commands so far:

- **Controls are a list the service offers for a session now.** A caller draws the ones it knows and hides the rest. A mode such as shuffle is a choice among named values.
- **A third grant.** Reading the catalog, seeing sessions and sending commands are each separate. The commands grant is `controls`.
- **A held-open feed of changes** may come with them, for a caller that needs to show a pause the moment it happens. Major 1 needs none: a clock is a baseline, and a caller reads again when it wants a fresh one.

They join major 1 as features, named in the connection answer, when a first service and a first caller have been built against them.

## Feature `rate`: the speed of a session

A service that offers it names `rate` among the profile's features in the connection answer. A key may use it when its grants include `controls`, which a person turns on for each caller, apart from `sessions`.

**In a session.** For a key with `controls`, a session lists the commands it takes now by name, `rate` among them when it takes a speed: `"controls": ["play", "pause", "skip", "previous", "next", "rate"]`. A session that does not list `rate` takes no speed: a song plays at its own speed. A key without the grant never sees the field. `rate` in a session is the speed its player last confirmed, and the title's own (1) until a player has.

**The command.**

| Call | Answer |
| --- | --- |
| `POST {base}/sessions/{id}/rate` with `{"rate": 1.25}` | `200` and the speed the player confirmed |

The answer is what the player says it now plays at, never only what was asked:

```json
{ "rate": 1.25, "range": { "min": 0.5, "max": 3, "step": 0.05 } }
```

With it, what the player offers when it said so: a `range` (`step` when the player has one), or a list of `rates`. A caller that shows a speed control draws it from these and no other speeds. Every listener and speaker on the session hears the new speed: a session is one title for one listener, played one way.

| Status | `error` | When |
| --- | --- | --- |
| 400 | `invalid` | The body is not `{"rate": <a number above 0>}` |
| 403 | `not_granted` | The key may not send commands |
| 404 | `not_found` | No session by that id for this key, or it ended |
| 409 | `not_offered` | The session takes no speed now |
| 422 | `rate_unsupported` | The player does not offer that speed |
| 503 | `unavailable` | The player could not be asked or did not confirm |

Worked exchanges are in [`examples.json`](examples.json): `rate`, `rate-choices`, `rate-unsupported` and `rate-not-offered`.

**A caller**

- Sends a speed only when a person chose one, and draws the choice from what the last answer offered.
- Counts a session's clock on at the confirmed `rate`, and reads `GET {base}/sessions` again after a change.
- Leaves a session's speed alone when the session no longer lists `rate`.

## Feature `transport`: play, pause, skip, and the part before or after

A service that offers it names `transport` among the profile's features. It is used under the same `controls` grant as `rate`, and a session lists the ones it takes in `controls`.

| Call | Body | What it does |
| --- | --- | --- |
| `POST {base}/sessions/{id}/play` | `{}` | Plays |
| `POST {base}/sessions/{id}/pause` | `{}` | Pauses. Every speaker on the session hears the pause |
| `POST {base}/sessions/{id}/skip` | `{"seconds": 30}` | Moves 30 seconds forward, or back with `-30`. No other amount is taken |
| `POST {base}/sessions/{id}/previous` | `{}` | The chapter before, or the song before. Where it lands inside the part is the player's own rule, as its own button's is |
| `POST {base}/sessions/{id}/next` | `{}` | The chapter after, or the song after |

A song takes `play`, `pause`, `previous` and `next`; it moves by the song, so it takes no `skip`.

The answer is `200` with `{"done": true}` once the player has taken the command. It carries no position: a caller reads `GET {base}/sessions` for the new place and state, which may take a moment to show it.

| Status | `error` | When |
| --- | --- | --- |
| 400 | `invalid` | The body is not the one in the table above |
| 403 | `not_granted` | The key may not send commands |
| 404 | `not_found` | No session by that id for this key, or it ended, or no command by that name |
| 409 | `not_offered` | The session does not take that command now |
| 422 | `skip_unsupported` | A skip of another amount than 30 seconds |
| 503 | `unavailable` | The player could not be asked or did not take it |

Worked exchanges are in [`examples.json`](examples.json): `pause`, `skip` and `skip-unsupported`.

**A caller**

- Sends a command only when a person asked for it, on the caller's own buttons or on a speaker's.
- Draws only the commands the session lists now.
- Reads `GET {base}/sessions` after a command before showing where the session is.
