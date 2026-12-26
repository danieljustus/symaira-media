# Symaira Media

![Symaira Media](docs/assets/social-preview.png)

Self-hosted media platform any household can run: request, find, download, organise, stream and remember films and series in one Rust server, administered in the browser and watched in an App Store app for iPhone, iPad, Mac and Apple TV. Agents work alongside humans through CLI and MCP; humans approve.

**Status:** pre-1.0. The MVP roadmap is built and verified locally: server and web (M1), acquisition with external clients and built-in Usenet and torrent engines (M2a, M2b), the macOS client and server app (M3), iPhone and iPad (M4), books and audiobooks (Stufe 2) and Apple TV (M5). The server for Mac is on the [releases page](https://github.com/danieljustus/symaira-media/releases); the apps are in internal TestFlight only. Next is validation by people, see [docs/05-validierung-und-roadmap.md](docs/05-validierung-und-roadmap.md).

What the server does: accounts, permissions and invitations, requests that show on Home once they arrive, libraries with matching against TVmaze and Wikidata, age ratings, playback in the browser (direct file or HLS), secret store, backup and restore, CLI and MCP for agents, Docker image for Linux amd64 and arm64.

```bash
make check                                   # fmt, clippy, tests
symmedia serve --data-dir ./data             # web UI and API on http://127.0.0.1:8484
docker buildx build --platform linux/amd64 -t symmedia .   # image with LGPL FFmpeg
```

Installation and operation (German): [docs/installation.md](docs/installation.md).

| Topic | Where |
|---|---|
| Installation and operation (German) | [docs/installation.md](docs/installation.md) |
| Agent tool contract | [contracts/agent-tools.schema.json](contracts/agent-tools.schema.json) |
| App review, demo mode and clip licenses (German) | [docs/app-review.md](docs/app-review.md) |
| Planning index (German) | [docs/README.md](docs/README.md) |
| Product brief | [docs/02-produktbrief.md](docs/02-produktbrief.md) |
| Architecture and ADRs | [docs/04-architektur.md](docs/04-architektur.md), [docs/adr/](docs/adr/) |
| Roadmap and spikes | [docs/05-validierung-und-roadmap.md](docs/05-validierung-und-roadmap.md) |
| Decisions | [docs/entscheidungen.md](docs/entscheidungen.md) |
| Product boundaries (snapshot) | [docs/product-boundaries.md](docs/product-boundaries.md) |

Symaira Media ships no content, indexer lists or sources.

## License

Apache-2.0, see [LICENSE](LICENSE).
