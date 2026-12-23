# Perebros

Send files between your Mac and phone over Wi-Fi. Files go directly between devices. No cloud storage or phone app required.

**[Download Perebros for Apple silicon](https://github.com/P4ll/perebros/releases/latest/download/Perebros-macOS-arm64.zip)** · macOS 11 or later

## Connect your phone

1. Unzip the download, move `Perebros.app` to Applications, and open it.
2. Connect both devices to the same Wi-Fi network. Allow local network access if macOS asks.
3. Click the two arrows in the Mac menu bar and select **Show QR Code**.
4. Scan the code with your phone’s camera and open the link in your browser.

Perebros isn’t signed with an Apple Developer ID. If macOS blocks the first launch, go to **System Settings → Privacy & Security** and click **Open Anyway** for Perebros.

## Send files

- **Mac to phone:** Select **Choose Files…** in the Perebros menu. On your phone, tap the download arrow next to a file.
- **Phone to Mac:** Tap **Choose files** in your phone’s browser. Files are saved to `~/Downloads/Perebros`. If a name is already taken, Perebros adds a number instead of overwriting the file.

To stop sharing one file, select **Open in Browser** on your Mac and click the × next to the file. The original stays on your Mac.

**Use a trusted network.** Transfers use unencrypted HTTP. Anyone on the network with the link can download shared files and send files to your Mac. Select **Quit Perebros** when you’re done to disable the link.

## Build from source

On a Mac with Rust 1.91 or later, run these commands from the project folder:

```sh
cargo build --release --locked
./target/release/perebros
```
