# Home media contracts

Small HTTP contracts that let programs on one home network work together without knowing each other. A program that plays sound, a program that controls speakers, and a program that manages speaker presets or playlists can each be written once against a contract here, and then work with any other program that answers the same contract.

No contract here names a product. A program implements a contract, never another program.

**Writing an integration? Start with the [guide](GUIDE.md).** It says which side you are on, shows the smallest version that works ([`examples/`](examples/)), and how to check yours ([`tools/check_catalog.py`](tools/check_catalog.py)).

## The profiles

A **profile** is one contract: a short list of calls with fixed shapes. Each has a name and a major version.

| Profile | Who answers it | Who calls it | State |
| --- | --- | --- | --- |
| [`speaker-controller`](speaker-controller/v1.md) major 1 | Anything that can start a speaker | Anything that serves stream addresses | In use |
| [`media-catalog`](media-catalog/v1.md) major 1 | Anything with titles to play | Anything that lets a person choose a title | In use, including the [`files` feature](media-catalog/files.md) |
| [`playback-sessions`](playback-sessions/v1.md) major 1 | A catalog service that can say what is playing | Anything that shows playback or controls speakers | The read is in use. [Commands are proposed](playback-sessions/README.md); the first, media controls and speed, are answered by a first service |
| [`listening-reports`](listening-reports/README.md) major 1 | A catalog service whose titles are also heard elsewhere | Anything that plays a copied title | In use |

## Rules every profile follows

- **One base address.** A person gives the caller a base address, such as `http://192.168.1.10:7461/apps/v1`. Every path in a profile is appended to it. The service chooses its base freely.
- **One key.** Every call sends `Authorization: Bearer <key>`. The service that answers issues the key and decides what it allows. The caller sends the key to that base's origin only, never to another host, and never follows a redirect with it.
- **JSON.** Bodies are UTF-8 JSON. A caller ignores fields it does not know. A service may add fields within a major version; it never removes or renames one.
- **Errors.** A refusal is a status outside 200 to 299 with `{"error": "<code>"}`, and may add `"message"` in plain words. Each profile lists its codes. A service may answer `429 {"error": "rate_limited"}` to a caller that keeps sending a wrong key.
- **Nothing is cached.** Every answer carries `Cache-Control: no-store`.
- **Ids are opaque.** An id is 1 to 128 characters from `A-Z a-z 0-9 . _ ~ -`, and never `.` or `..` alone, so it is always one safe step of a path. A caller reads nothing into it.
- **Home only.** These contracts are for programs on one home network. Nothing here is designed for the open internet.

## Versions

A major version only grows. A change that would break a caller becomes the next major, served beside the old one. Optional parts are **features**, named in the service's connection answer; a caller that does not know a feature ignores it.

## Checking an implementation

Each profile has an `examples.json`: named exchanges, each a request and the answer it gets. A service is checked by sending the requests and comparing the shape of what comes back. A caller is checked by pointing it at a stand-in that replays the answers.

Programs that implement a profile keep a copy of its folder and say which copy in their own tests, so that a change here is taken up on purpose.

## Joining in

- A program with titles to play answers `media-catalog`.
- A program that can start speakers answers `speaker-controller`.
- A program with an interface of its own gets a small adapter: a separate program that answers a profile and calls the other interface. Neither side changes.
