# media-catalog major 1: the `files` feature

The `files` feature extends [`media-catalog` major 1](v1.md) so an authorized caller can copy a title's original audio files.

A caller copies a title's audio somewhere that plays without the service, such as a portable player or a device's own storage. The service decides which titles may be copied: only those whose source allows it. The service passes on the title's original files as they are. Anything the caller needs beyond that (cutting, joining, converting) is the caller's own work.

## Connection, grant and title

- Feature `files` in the connection's `media-catalog` profile; grant `files`, separate from `catalog`. A key without it never sees the fields below.
- A title the key may copy has `"files": true`, in the list and in detail. Absent means no. A source may say `"files": true` too, meaning its titles may be copied in general; a title can still be absent (the account may not download it).

## The files

```
GET {base}/items/{id}/files
```

`listener` is an optional query parameter: which listener's account reads the files, when the title lists several.

```json
{
  "files": [
    {
      "id": "f1",
      "number": 1,
      "content_type": "audio/mp4",
      "size_bytes": 86416384,
      "duration_seconds": 5411.6,
      "start_seconds": 0,
      "etag": "\"a41f\""
    }
  ],
  "chapters": [
    { "number": 1, "title": "Opening Credits", "start_seconds": 0, "duration_seconds": 11.6 },
    { "number": 2, "title": "Chapter 1", "start_seconds": 11.6, "duration_seconds": 1800 }
  ]
}
```

- A read: it starts no playback, opens no session, moves no position.
- `files` are in playing order, counted from 1. `start_seconds` is where the file starts on the title's timeline; `duration_seconds` is its length.
- `content_type` is the original's own type. `size_bytes` is its exact size.
- `chapters` are on the title's timeline and may cross files. The list may be empty. A chapter's `number` is the title's part number (as in the title's `parts`).
- `id` is stable for the title. A changed `etag` means the file changed.

## The bytes

```
GET {base}/items/{id}/files/{file}
```

The answer is the original file, unchanged, with `Content-Type`, `Content-Length`, `ETag` and `Accept-Ranges: bytes`. `listener` may be given as for the list.

- One range, `Range: bytes=a-b` (or `a-`, or `-n`), answers `206` with `Content-Range` and only those bytes.
- A caller saves the whole body before using it, and refuses a body shorter than `Content-Length`.

## While the files are not ready

Some services have to get a file first, such as a bought book from its shop. Both calls then answer `409 files_unavailable` with `Retry-After` in seconds, and these fields beside `error` and `message`:

```json
{
  "error": "files_unavailable",
  "message": "The service is downloading this file now. Ask again shortly.",
  "state": "downloading",
  "ahead": 0,
  "received_bytes": 104857600,
  "total_bytes": 373293056
}
```

| Field | When | Meaning |
| --- | --- | --- |
| `state` | Whenever the files are on their way | `waiting` for its turn, or `downloading` |
| `ahead` | With `state` | How many titles come before this one, the one downloading now included. It can stay the same for a long time, and is 0 while downloading. |
| `received_bytes` | While downloading | What has arrived so far. It can stand at the whole size for a moment while the service checks the file. |
| `total_bytes` | While downloading, when known | About how much there is to come. The source may have rounded it, so use it to show how far along the file is. The exact size is `size_bytes` in the list. |

- Ask again after `Retry-After`. A service may give up a title's place when its caller stops asking, after five minutes at the soonest.
- A 409 with no `Retry-After` will not change by waiting, and carries none of these fields.
- A caller that does not know a `state` treats it as `waiting`. A service that cannot tell leaves the fields out.

## Refusals (added)

| Status | `error` | When |
| --- | --- | --- |
| 403 | `not_granted` | The key lacks `files` |
| 409 | `files_unavailable` | This title cannot be copied now; `message` says why (for example, the account may not download). With `Retry-After`, the files are [on their way](#while-the-files-are-not-ready) |
| 416 | `range_not_satisfiable` | A range the file cannot meet; `Content-Range: bytes */<size>` gives its size |
