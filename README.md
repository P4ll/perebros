# Perebros

Send files between your Mac and phone over Wi-Fi. Files go directly between devices. No cloud storage or phone app required.

**[Download Perebros for Apple silicon](https://github.com/P4ll/perebros/releases/latest/download/Perebros-macOS-arm64.zip)** · macOS 11 or later

## Connect your phone

1. Unzip the download, move `Perebros.app` to Applications, and open it.
2. Connect both devices to the same Wi-Fi network. Allow local network access if macOS asks.
3. Click the two arrows in the Mac menu bar and select **Show Browser QR Code**.
4. Scan the code with your phone’s camera and open the link in your browser.

Perebros isn’t signed with an Apple Developer ID. If macOS blocks the first launch, go to **System Settings → Privacy & Security** and click **Open Anyway** for Perebros.

## Send files

- **Mac to phone:** Select **Choose Files…** in the Perebros menu. On your phone, tap the download arrow next to a file.
- **Phone to Mac:** Tap **Choose files** in your phone’s browser. Files are saved to `~/Downloads/Perebros`. If a name is already taken, Perebros adds a number instead of overwriting the file.

To stop sharing one file, select **Open in Browser** on your Mac and click the × next to the file. The original stays on your Mac.

**Use the browser link only on a trusted network.** It uses unencrypted HTTP. Anyone on the network with that link can download shared files and send files to your Mac. Quit Perebros to stop sharing.

The network switching, speed test and Android features below require a [build from source](#build-from-source).

## Transfer without a router

Turn on your phone’s hotspot (5 GHz if available), connect the Mac to it, then scan the current QR code on the Mac. This is a normal Wi-Fi hotspot, not Wi-Fi Direct. Some phones block connections to hotspot clients. Your Mac may use mobile data for other traffic while connected.

When the Mac changes networks, Perebros keeps the list of files, closes the old connections and issues a new browser link. Scan the new QR code. If a browser upload was interrupted, send that file again.

## Check the speed

Start a speed test **on the phone**, not in a second browser on the Mac. It measures both directions without saving a file. Each direction transfers the selected amount, so a 5 GB test sends 10 GB in total. Compare the same size on both networks. Results are in decimal MB/s.

## Pair the optional Android app

Choose **Pair Android App…** in the Mac menu, then **Scan Mac pairing QR** in the Android app. Confirm the Mac on your phone. You can also open **Android app pairing → Show Android pairing QR** on the Mac browser page. The Android code authorizes one device, expires after two minutes and pins the Mac’s TLS certificate. Keep it private. Pairing survives restarting the Mac app. You can forget all paired phones from the Mac browser.

The separate browser QR opens an HTTP link, not a pairing request. If the app detects that code, you can open it in the browser on a trusted network or keep scanning for the Android code.

Use **Share → Perebros** on Android to send files. To receive them, tap the refresh icon next to **Shared by this Mac**, then tap a file. Files appear in `Downloads/Perebros`. The app uses HTTPS, finds the paired Mac over Bonjour and can resume interrupted transfers while the Mac app is running. Keep space available on the phone for a temporary copy.

Tap the three dots next to **Paired Mac** to pair another Mac, switch Macs, set the LAN address or forget a Mac. Tap **Connection** to choose how to transfer files:

- **LAN** keeps the current networks. This is the default.
- **Wi-Fi Direct** starts on the same network. The phone creates a temporary group, preferring 5 GHz. Approve the switch on the Mac to join it as a Wi-Fi client. This can interrupt internet access. macOS may require Location Services to identify the current Wi-Fi. If the previous network does not reconnect automatically, select it in the Mac Wi-Fi menu.
- **Automatic** also requires permission to switch networks for the comparison. It measures download speed on both links and offers Direct if it is at least 20% faster. Decline to use the original network.

## Build from source

On a Mac with Rust 1.91 or later, run these commands from the project folder:

```sh
cargo build --release --locked
app=target/Perebros.app
mkdir -p "$app/Contents/MacOS"
cp macos/Info.plist "$app/Contents/"
cp target/release/perebros "$app/Contents/MacOS/"
codesign --force --sign - "$app"
open "$app"
```

For the optional Android app, use JDK 17 or later, Gradle 8.11.1 and an Android 10 or newer phone. With USB debugging enabled and the phone authorized:

```sh
gradle -p android test assembleDebug
adb -d install -r android/build/outputs/apk/debug/perebros-debug.apk
```
