# harbour-opencode-companion

Native Sailfish OS client for the [opencode](https://opencode.ai) server.
The opencode engine always runs on your computer (`opencode serve`); the
phone is a thin monitor and chat client:

- **Sessions** — everything the server knows, live-updated; create new
  sessions from the server's project list, long-press to rename or delete.
- **Agent activity** — the session list shows a live braille spinner while
  an agent is working, just like the opencode CLI.
- **Chat** — watch the agent work as it works: streamed text, reasoning and
  tool calls arrive over SSE; send prompts and stop runs from the phone.
  Markdown renders rich (tables scroll horizontally when wide); the composer
  shows the session's mode word (a tap flips between **plan** and **build**)
  and model word (a tap opens the model picker, variants included). The
  header has **Compact** and **Changes** (the session diff page) links.
- **Saved permissions** — review and revoke the "always allow" rules the
  project remembers.
- **Connection** — point the app at any `opencode serve` instance on your
  LAN (Basic auth, the password `opencode serve` prints at startup).

## Coupling the opencode CLI with your phone

The app does **not** run agents itself. The opencode CLI on your computer is
the engine; the phone app is a remote control for the same server, so
sessions, chats and permission prompts are shared between both.

### What you need

- the [opencode](https://opencode.ai) CLI installed on your computer,
- this app installed on your Sailfish OS phone,
- computer and phone on the same network (LAN / WiFi).

### 1. Start the server on your computer

```sh
opencode serve
```

It prints the server address and a password, for example
`http://192.168.0.226:49374` with user `opencode`. The same values are stored
in `~/.config/opencode/service.json` on the computer. Leave the server running
while you use the phone.

If the CLI started the shared background service implicitly, retrieve the
current password with:

```sh
opencode service get password
```

The server address is available with `opencode service status`.

### 2. Connect the app on your phone

1. Open the app — it starts on the **Connection** page.
2. **Server address**: paste the address `opencode serve` printed
   (e.g. `http://192.168.0.226:49374`).
3. **Username**: `opencode` (already filled in).
4. **Password**: the password from the server startup output.
5. Tap **Connect**.

The server address is saved on the phone (mode `0600`), and the password is
stored in Sailfish Secret Store, so you only do this once — unless the server
address or password changes.

### 3. Pair with a QR code (optional)

Instead of entering the address and password manually, run `opencode pair` on
your computer. On the phone, open **Connection → Scan QR code**, capture the
printed QR code, and the app will redeem the pairing code and connect.

### 4. Use the phone as a remote control

- The **session list** shows every session the server knows, with a live
  `⠋ agent working` spinner while an agent is active. Long-press a session to
  rename or delete it; **New session** creates one in a chosen project.
- Tap a session to open the **chat**: streamed agent output appears live, and
  you can send prompts, switch plan/build mode, pick a model, compact the
  session or inspect its **Changes** (diff).
- Permission and form prompts asked by the agent are answered right on the
  phone; **Saved permissions** lets you review and revoke "always allow"
  rules.
- **Statistics** — open the Sessions menu and choose **Statistics** to see
  session, prompt, token, tool, and model usage.

Everything you do in the terminal CLI and on the phone happens in the same
sessions — the phone simply follows along.

### Troubleshooting

- **Connection failed**: make sure `opencode serve` is running on the computer
  and that phone and computer are on the same network. The connection is plain
  HTTP on your LAN — do not expose the server to the internet.
- **The port changed**: the port is not pinned; when `opencode serve`
  restarts it may get a new one. Open the Connection page and update the
  **Server address** with the new URL.

## Development

Architecture, security notes, building, testing, deploying and the protocol
reference are in [README-dev.md](README-dev.md).

## License

MIT — see [README-dev.md](README-dev.md) for the vendored libraries' notices.
