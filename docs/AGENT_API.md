# evaTorrent agent API

Lets an AI agent, or any script, find a movie or series and download it into the folder evaTorrent is configured to use (`DOWNLOAD_DIR`, `/downloads` in Docker).

## Get a token

1. Sign in to the web UI as the administrator (people from `ALLOWED_EMAILS` do not see the **API** button).
2. Click **API** (key icon) in the top bar, enter a name such as `Claude agent`, and click **Create token**.
3. Copy the token (`eva_…`). It is shown once; only a SHA-256 hash is stored.
4. Optional: open **Instructions to paste into your agent** and copy them. They already contain your server URL and token.

Revoke a token from the same screen at any time; it stops working immediately.

## What a token can and can't do

| Can | Can't |
|---|---|
| Search torrents and Discover (movie/TV info) | Delete torrents or files |
| Start downloads (into the configured download folder) | Change settings, speed limits or files |
| Read download progress | Create or revoke tokens, or use any other `/api/*` endpoint |

Every request needs `Authorization: Bearer <token>`. Bad tokens are rate-limited.

## Endpoints

### `GET /api/agent`
Self-describing help: workflow, parameters, download folder. A good first call for an agent.

### `GET /api/agent/search?q=…&category=…&limit=…`
- `q`: write it like a Google search. Include the year for movies (`Mr Nobody 2009`) and `SxxEyy` or `season N` for series (`The Bear S03E04`, `Law and Order SVU season 2`).
- `category`: `all` (default), `movies`, `series`, `software`, `games`, `books`.
- `limit`: 1–50, default 10.

Results are ranked best first (title match, then seeders):

```json
{
  "query": "mr nobody 2009 movie",
  "interpreted_as": "mr nobody 2009",
  "results": [
    {"info_hash": "4c632cef8092afe521ff623c0299175165c07df9",
     "title": "Mr. Nobody (2009) [Extended] 1080p BrRip mkv - 1.5GB - YIFY",
     "size": "1.52 GB", "seeders": 177, "leechers": 17,
     "category": "Movies", "source": "The Pirate Bay"}
  ]
}
```

### `GET /api/agent/discover?q=…&type=…&year=…`
Identify a title before searching: returns type, title, year, overview, IMDb link and a ready-made `search_hint`.

### `POST /api/agent/download`
Send exactly one of:

```json
{"info_hash": "4c632cef8092afe521ff623c0299175165c07df9"}
{"query": "Mr Nobody 2009", "category": "movies"}
{"magnet": "magnet:?xt=urn:btih:..."}
```

Optional: `"sequential": true` downloads in order so playback can start early.
`query` searches and downloads the best-ranked result that has seeders; the response's `picked` field says which one.

```json
{"started": true, "info_hash": "...", "name": "...", "picked": {...},
 "download_dir": "/downloads", "status_url": "/api/agent/torrents/<info_hash>"}
```

### `GET /api/agent/torrents` and `GET /api/agent/torrents/{info_hash}`
`status`, `progress_percent`, `download_speed_bps`, `eta_seconds`, `peers_connected`, `error`, `files_moved`.

- `checking`: everything has arrived and is being read back from the disk. `completed` means that this check has passed.
- `files_moved: true`: the download is complete, and its files are no longer in the download folder, usually because the server moved them to a library.

## Example with curl

```bash
TOKEN=eva_xxxxxxxx
BASE=https://torrent.example.com
curl -s -H "Authorization: Bearer $TOKEN" "$BASE/api/agent/search?q=big+buck+bunny"
curl -s -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
     -d '{"query":"big buck bunny"}' "$BASE/api/agent/download"
curl -s -H "Authorization: Bearer $TOKEN" "$BASE/api/agent/torrents"
```

## Notes for agents
- Confirm with the owner before very large downloads (over ~20 GB) or when the best match's title clearly differs from what was asked.
- If a search returns nothing, check the title and year with `/api/agent/discover` and search again with its `search_hint`.
