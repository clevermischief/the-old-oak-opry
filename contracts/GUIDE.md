# Integrating a service

This guide is for someone who wants a program of their own to work with the programs that already speak these contracts: a media server, a radio, a home-automation hub, a kiosk, a script. It says which contract to pick, what the smallest working version looks like, and how to check it.

Nothing here names a product. A program implements a contract, and then works with every program that speaks the other side of it.

## Pick your side

There are four roles. One program may play more than one.

| You have | Your role | What you do | Read |
| --- | --- | --- | --- |
| Titles a speaker could play: books, albums, stations | **Catalog service** | Answer `media-catalog` | [Offering titles](#offering-titles) |
| A screen where a person chooses what goes into a preset, playlist, or scene | **Picker** | Call `media-catalog` | [Picking titles](#picking-titles) |
| A way to make speakers play: your own speakers, or a hub that controls some | **Speaker controller** | Answer `speaker-controller` | [Starting speakers](#starting-speakers) |
| Stream addresses, and a wish to start a speaker on one | **Stream server** | Call `speaker-controller` | [Asking for a speaker](#asking-for-a-speaker) |

The sound never travels through these contracts. A speaker fetches a stream address by itself, from whatever serves it. The contracts only carry what to play and where.

## How two programs are connected

A person does it once, on the side that calls:

1. In the program that **answers**, they make a key and choose what it allows.
2. In the program that **calls**, they enter the answering program's base address and that key.

That is the whole pairing. The base address is any address the calling program's own server can reach, such as `http://192.168.1.10:7461/apps/v1`. Every path in a contract is appended to it. The key travels as `Authorization: Bearer <key>` on every call.

## Offering titles

You answer [`media-catalog`](media-catalog/v1.md). A picker then shows your titles to a person, who chooses one; the picker asks you for the address a speaker plays and saves it to a preset or player.

**The smallest catalog that works** answers four calls:

| Call | You answer |
| --- | --- |
| `GET {base}/connection` | Your name, and that you speak `media-catalog` major 1 |
| `GET {base}/sources` | At least one source: an id and a name |
| `GET {base}/items` | Your titles, each with `id`, `source`, `kind`, `title`, `availability`, `layouts` |
| `POST {base}/items/{id}/streams` | The address a speaker plays for that title |

[`examples/minimal_catalog.py`](examples/minimal_catalog.py) is exactly that, in one file with no dependencies. Run it, point a picker at it, and you have a working integration to grow from:

```sh
python examples/minimal_catalog.py --key my-secret-key --stream https://radio.example/streams
```

**Then add what you have.** Each of these is optional, and a picker copes without it:

- `authors`, `narrators`, `duration_seconds`: shown in the list, and searched.
- `GET {base}/items/{id}`: a description and the chapters or tracks.
- `GET {base}/items/{id}/cover` and `GET {base}/sources/{id}/icon`: pictures. Say `"cover": true` on the title and `"icon": true` on the source.
- `listeners`: when a title can play for one of several people, each with their own place in it. The picker asks "Who is this for?" and sends the chosen `listener` with the address request. Give each a stable `id`.
- `GET {base}/streams`: every address that exists, so a picker can tell later which title an address stands for.
- `per_part`: one address for each chapter or track, for a picker that puts each on a track of its own. Name `per-part` in the connection's features and `per_part` in the title's `layouts`. See "One address for each part" below.

**Rules that are easy to get wrong**

- **A read changes nothing.** No `GET` may start playback, wake a device or make an address. A picker lists your titles every time a person opens it.
- **Asking twice gives the same address.** `POST .../streams` with the same body returns the same `url` and the same stream `id`.
- **An address plays with no key.** A speaker cannot send a header. If the address needs to be secret, put the secret in the address itself.
- **An address is written the way a URL library writes it:** lower-case scheme and host, no default port, no fragment. Pickers keep it and compare it byte for byte.
- **Ids never change and are one safe step of a path:** 1 to 128 characters from `A-Z a-z 0-9 . _ ~ -`, never `.` or `..` alone. A renamed title keeps its id.
- **A title the key may not see answers `404 not_found`,** exactly as one that does not exist.
- **Refuse with a code, not a sentence.** `{"error": "not_found"}` is what a picker reads. `"message"` is for a person debugging.
- **Every answer carries `Cache-Control: no-store`.**
- **Never send a redirect.** A careful picker treats one as a failure, so the key is never carried somewhere else.

## Picking titles

You call [`media-catalog`](media-catalog/v1.md). The person gives you a base address and a key.

1. `GET {base}/connection`. Go on only if `format` is `media-connection`, `version` is 1, and `profiles` lists `media-catalog` with `major` 1. Keep the `features`.
2. `GET {base}/sources` and `GET {base}/items` to draw the list. Follow `next_cursor` while it is a string, up to a limit of your own.
3. When a person picks a title with two or more `listeners`, ask who it is for. Offer "whoever's speaker it is" as well: that sends no `listener`.
4. `POST {base}/items/{id}/streams` and use the `url` it returns. When the title's `layouts` has `per_part` and the person wants one track for each part, send `"layout": "per_part"` and use the `url` of each entry, in order.

**What a careful picker does**

- Sends the key to the saved base's origin only, and never follows a redirect.
- Builds every request address from the saved base and checked ids. Nothing the service answered becomes part of a path unchecked.
- Reads a bounded answer: a few megabytes of JSON, a couple for a picture, and only `image/png`, `image/jpeg` or `image/webp`.
- Ignores fields it does not know, and copes with every optional field being absent.
- Shows the service's own words (`name`, `title`, a listener's `label`, `availability_reason`) as plain text, never as markup.
- Treats an address as a secret: not logged, not shown where it is not needed.
- Never fetches or previews an address while a person is only browsing.
- Keeps working when the service is away. A saved preset plays without the picker, the key, or the connection.

## Starting speakers

You answer [`speaker-controller`](speaker-controller/v1.md). A stream server then lists your speakers, starts one on an address, and stops it.

| Call | You do |
| --- | --- |
| `GET {base}/speakers` | List the speakers this key may use: `id`, `name`, `online`, `playing`, `stream_url` |
| `POST {base}/speakers/{id}/play` with `{"stream_url": "..."}` | Make that speaker play that address, over whatever it is doing. If the caller added `"occupancy": "if_idle"` and the speaker is already playing, refuse with `in_use` instead |
| `POST {base}/speakers/{id}/stop` | Stop that speaker |

[`examples/minimal_controller.py`](examples/minimal_controller.py) answers all three for two pretend speakers and prints what it was asked. Replace the print with your own way of starting a speaker.

- **You do not fetch the address.** The speaker does. That keeps your controller from being used to fetch things for a caller.
- **`sent` means the command went out,** not that sound was heard.
- **You do not judge the command.** If the key allows it, send it on. The one judgment a caller may ask of you is `"occupancy": "if_idle"`: refuse with `in_use` when the speaker is already playing. A caller may also read `playing` first and decide for itself.
- **Say why you refused,** in one of the codes: `offline`, `not_allowed`, `no_source`, `closed`, `in_use`.
- **`stream_url` may be a secret.** Give it only to a key allowed to see it.

## Asking for a speaker

You call [`speaker-controller`](speaker-controller/v1.md). List the speakers, let a person pair one with an address or a room, and keep the controller's `id` with the name it gave.

- Call `play` with the whole address, exactly as you would hand it to a speaker.
- Before `stop`, read the list and stop only a speaker whose `stream_url` is one of yours. `stop` itself stops anything.
- A controller that does not answer must stop nothing else. Addresses already saved in speaker presets keep working without it.
- Give the person every refusal in plain words: asleep, not allowed, no way to play that address there.

## Checking an address

A picker or preset tool often checks that an address plays before keeping it. To a stream server a check looks like a speaker that hangs up at once, so both sides keep to this.

**A checker**

- Asks with `HEAD`, then a `GET` that reads at most a few kilobytes and hangs up. 4 KB is enough to tell the format and spot a playlist.
- Never holds an address open, and never fetches one to keep it ready. It checks again only when a person asks or the address changed.
- May skip the `GET` for an address a catalog has just given, with its `content_type`, and check with `HEAD` alone.

**A stream server**

- Answers `HEAD` with the type its `GET` sends, and changes nothing.
- Treats a `GET` that ends within a few seconds as a check. It may send sound from the first moment, but it keeps nothing of a check: no place moved in a title, no session a person would see, no player or tab held, no visit, no new speaker.
- Counts a caller as a listener, and as a speaker worth showing a person, only once it has stayed. Whatever a check touched is as it was before.

## Keys and the network

- **The answering side issues the key** and decides what it allows. A key is at least 128 bits of randomness.
- **One key, one caller.** Give each calling program its own, so one can be removed without the others.
- **Keys are compared in constant time** and never written to a log. Neither are addresses.
- **Home only.** These contracts assume both programs are on one home network. Do not publish either side to the internet.
- **Plain HTTP is allowed** between two programs on one machine or one home network; use HTTPS where you have it. A calling program must reach the base address from its **server**, which may be a different network from the one the speakers are on.
- **The address a speaker plays** may be on another host than the base address. The key is never sent there.

## Checking your work

- **Read the worked exchanges.** Each profile has an `examples.json`: a request and the answer it gets. Your answers should have the same fields, holding the same kinds of value.
- **Run the checker against a catalog service:**

  ```sh
  python tools/check_catalog.py http://127.0.0.1:8765 my-secret-key
  ```

  It only reads, unless you add `--make-address`, which also asks for one title's address. It checks the connection answer, the required fields, the id and address rules, `no-store`, and that a wrong key and an unknown title are refused as the contract says.
- **Try the examples against each other.** `minimal_catalog.py` passes the checker; start there if yours does not.
- **Keep a copy.** Put the profile's folder in your repository and name the copy in a test, as the programs that speak these contracts do, so that a change here is taken up on purpose.

## One address for each part

When a catalog service offers `per_part` for audiobooks, pickers can rely on these behaviors:

- **A part's address starts that part,** unless the listener is already inside it: then the sound carries on with no break. Asking again from the same speaker carries on too.
- **The sound plays on past the part's end,** into the next part, as the whole title's address would. It does not stop at the boundary. A player left on part 5 plays part 6 while still showing part 5.
- **Moving the player on is the caller's part.** A program that wants the player to show the right part tells it to go to the next track when a part ends. That lands inside the part already playing, so the listener hears no break. A program learns where the sound is from [`playback-sessions`](playback-sessions/v1.md): the session says which part is playing and which addresses it is heard on. Without it the book still plays through correctly; only the display stays behind.
- **A speaker moving between parts of the title it is playing** is a listener at once: the part it asks for is done straight away, and a service may step back a moment so that what the speaker had not yet played is heard. Any other caller is a listener only once it has stayed, so a stream check on a part's address moves nothing.

## Saying what is playing

[`playback-sessions`](playback-sessions/v1.md) is one read, `GET {base}/sessions`, answered at the same base as the catalog and under a grant of its own.

**A service**

- Lists a session only once a listener has stayed for it, never for a check.
- Gives each clock as a baseline: a position and when it was read. It pushes nothing.
- Lists the stream ids a session is heard on, and never a speaker's name or address.
- Lets a person turn the grant on for each caller. Reading the catalog does not include it.

**A caller**

- Reads only while it has something to show: one of its own speakers is playing an address of that service.
- Ties a speaker to a session through the address the speaker itself says it is playing. A session alone never marks a speaker as playing.
- Counts clocks on by itself between reads, and reads again just after a part is due to end.
- Asks a speaker where it is before moving it to the part now playing. A person who changed something on the speaker is left alone.

## What is coming

Commands to what is playing are [proposed](playback-sessions/README.md), not fixed. The first, play, pause, skip, the part before or after (feature `transport`) and a session's speed (feature `rate`), under a `controls` grant, are answered by a first service and are ready for a first caller to try; each is fixed once one has been built against it. A jump to a time or shuffle should not be built against yet. Reading what is playing is fixed: [`playback-sessions`](playback-sessions/v1.md) major 1.

## Changing a contract

A major version only grows: new optional fields, new optional calls, new features named in the connection answer. A caller must already ignore what it does not know, so growth breaks nobody. Anything else is a new major, served beside the old one. When you need something the contract lacks, add it as an optional feature, write the exchange into `examples.json`, and update every pinned copy together.
