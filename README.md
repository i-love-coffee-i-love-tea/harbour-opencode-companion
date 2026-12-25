# harbour-opencode-companion

Native Sailfish OS client for the [opencode](https://opencode.ai) server.

The opencode engine always runs on your computer (`opencode serve`); the
phone is a remote control for that server. Sessions, chats and permission
prompts are shared between the terminal CLI and the phone.

## Permissions

The app runs inside Sailjail. It asks for three permissions — and only those:

- **Internet** — to reach the `opencode serve` instance on your LAN (WiFi).
- **Secrets** — to store the server password in Sailfish Secret Store. A
  `0600` copy in the app's settings file is the fallback when the store is
  unavailable.
- **Camera** — only for **Scan QR code**, to read the pairing QR code from
  `opencode pair`.

## Start the server on your computer

```sh
opencode serve
```

It prints the server address and a password, for example
`http://192.168.0.226:49374` with user `opencode`. The same values are stored
in `~/.config/opencode/service.json` on the computer.

If the CLI started the shared background service implicitly:

```sh
opencode service status   # address
opencode service get password
```

## Connect the app

1. Open the app — it starts on the **Connection** page.
2. **Server address**: paste the address printed by `opencode serve`
   (e.g. `http://192.168.0.226:49374`).
3. **Username**: `opencode` (already filled in).
4. **Password**: the password from the server startup output.
5. Tap **Connect**.

The address is saved on the phone (mode `0600`); the password goes to
Sailfish Secret Store. You only do this once — unless the address or
password changes.

### Pair with a QR code (optional)

Run `opencode pair` on your computer, then on the phone open
**Connection → Scan QR code**, capture the printed QR code, and the app
redeems the pairing code and connects.

## Use the phone as a remote control

- **Sessions** — everything the server knows, live-updated; the list shows
  a live spinner while an agent is working. Long-press a session to rename
  or delete it; **New session** creates one in a chosen project.
- **Chat** — watch the agent work as it works: streamed text, reasoning and
  tool calls arrive over SSE; send prompts, stop runs, flip **plan**/**build**
  mode, pick a model, compact the session or inspect its **Changes** (diff).
  The composer header has **Compact** and **Changes** links.
- **Prompts** — permission and question prompts asked by the agent are
  answered right on the phone; **Saved permissions** reviews and revokes
  "always allow" rules.
- **Statistics** — open the Sessions menu and choose **Statistics** for
  session, prompt, token, tool and model usage.
- **Background** — while a shell command runs you can move it to the
  background from the chat (shown only where the opencode TUI offers `ctrl+b`).

## Troubleshooting

- **Connection failed**: make sure `opencode serve` is running on the
  computer and that phone and computer are on the same network. The
  connection is plain HTTP on your LAN — do not expose the server to the
  internet.
- **The port changed**: the port is not pinned; when `opencode serve`
  restarts it may get a new one. Update the **Server address** on the
  Connection page.

## Development

Architecture, security notes, building, testing, deploying and the protocol
reference are in [README-dev.md](README-dev.md).

## License

MIT — see [README-dev.md](README-dev.md) for the vendored libraries' notices.
