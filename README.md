# Perebros

Send files, folders, text and links between your Mac and phone over Wi-Fi. Nothing goes through the cloud. The phone browser is enough.

**[Download Perebros for Apple silicon](https://github.com/P4ll/perebros/releases/latest/download/Perebros-macOS-arm64.zip)** · macOS 11 or later

## Connect your phone

1. Unzip the download, move `Perebros.app` to Applications, and open it.
2. Connect both devices to the same Wi-Fi network. Allow local network access if macOS asks.
3. Click the two arrows in the Mac menu bar and select **Show Browser QR Code**.
4. Scan the code with your phone’s camera and open the link in your browser.

Perebros isn’t signed with an Apple Developer ID. If macOS blocks the first launch, go to **System Settings → Privacy & Security** and click **Open Anyway** for Perebros.

## Send files

- **Mac to phone:** Drop files or folders on the menu bar icon and choose **Anyone with the Link (Public)**. Or select **Share Files or Folders by Link…**. On your phone, tap the download arrow next to a file. Folders download as ZIP files.
- **Phone to Mac:** Tap **Choose files** in your phone’s browser. Files are saved to `~/Downloads/Perebros`. If a name is already taken, Perebros adds a number instead of overwriting the file.

To stop sharing one file, select **Open in Browser** on your Mac and click the × next to the file. The original stays on your Mac.

**Use the browser link only on a trusted network.** It uses unencrypted HTTP. Anyone on the network with that link can download shared files and send files to your Mac. Quit Perebros to stop sharing.

You can also select files in Finder and use **Services → Send with Perebros**. Leave enough disk space for a temporary ZIP if you’re sending a folder.

## Text, previews and history

- Copy text or a link on your Mac, then choose **Send Clipboard Text or Link To**. Perebros doesn’t watch the clipboard or open links for you.
- Use **Preview** to see a photo or play a video before downloading it.
- Transfer history shows completed file transfers. It doesn’t save clipboard text.
- Click a Mac notification to open the received files folder. Notifications don’t show filenames.

## Share with a specific phone

The download includes the Mac app only. For private transfers, [build the Android app](#build-from-source) and [pair it with your Mac](#pair-the-optional-android-app).

Choose **Send Files or Folders To** and pick the phone. You can also choose a recipient in the Mac browser window before sending files or text. Only that phone and the Mac can see what you send. Public items are visible to **everyone with the browser link** and all paired phones.

### Copy from Mac with one tap

1. Pair the Android app with the Mac. In the Mac menu bar, choose **Perebros → Allow Reading Mac Clipboard** and check your phone. Only enable this for a phone you trust: it can request clipboard text, including codes or passwords, until you uncheck it or forget the pairing.
2. On Android, long-press the home screen, open **Widgets → Perebros**, add **Copy from Mac** (1×1) and choose the paired Mac.
3. Copy text or a link on the Mac and tap the widget. Perebros must be running on the Mac and reachable over Wi-Fi. The widget copies the current text without opening the Android app or adding it to transfer history.

The widget does not poll the clipboard. Empty, concealed and oversized clips (over 64 KiB) leave the phone clipboard unchanged.

## Transfer without a router

Turn on your phone’s hotspot (5 GHz if available), connect the Mac to it, then scan the current QR code on the Mac. This is a normal Wi-Fi hotspot, not Wi-Fi Direct. Some phones block connections to hotspot clients. Your Mac may use mobile data for other traffic while connected.

When the Mac changes networks, Perebros keeps the list of files, closes the old connections and issues a new browser link. Scan the new QR code. If a browser upload was interrupted, send that file again.

## Check the speed

Start a speed test **on the phone**, not in a second browser on the Mac. It measures both directions without saving a file. Each direction transfers the selected amount, so a 5 GB test sends 10 GB in total. Compare the same size on both networks. Results are in decimal MB/s.

## Pair the optional Android app

Choose **Pair Android App…** in the Mac menu, then **Scan Mac pairing QR** in the Android app. Confirm the Mac on your phone. You can also open **Android app pairing → Show Android pairing QR** on the Mac browser page. The Android code authorizes one device, expires after two minutes and pins the Mac’s TLS certificate. Keep it private. Pairing survives restarting the Mac app. You can forget all paired phones from the Mac browser.

The separate browser QR opens an HTTP link, not a pairing request. If the app detects that code, you can open it in the browser on a trusted network or keep scanning for the Android code.

Use **Share → Perebros** on Android to send files, text or links. To send a directory, tap **Choose folder to send as ZIP**. Received files appear in `Downloads/Perebros`. The app uses HTTPS, finds the paired Mac over Bonjour and can resume interrupted transfers while the Mac app is running. Keep space available on the phone for a temporary copy.

Files addressed to your phone appear separately from **Shared by this Mac**. Accept them individually or enable **auto-receive** for that Mac. This never automatically downloads public files. To be notified while the app is not open, allow notifications and start **background listening**. Stop it from the app or its notification. Android may limit background operation.

Tap the three dots next to **Paired Mac** to pair another Mac, switch Macs, set the LAN address or forget a Mac. Tap **Connection** to choose how to transfer files:

- **LAN** keeps the current networks. This is the default.
- **Wi-Fi Direct** starts transferring over LAN while the phone prepares a temporary group. If the phone is already on 5 GHz, it first tries to reuse that channel. If Android refuses, it tries the 5 GHz band and then automatic selection. Approve the switch on the Mac. If data is still pending, uploads move at an acknowledged chunk boundary and downloads continue from the prefix saved on Android. A file that finishes before the switch stays on LAN. Declining, losing Direct, or using a Mac or phone that cannot make the handoff keeps or resumes the transfer on LAN.
- **Automatic** starts the same way, but measures download speed on both links. After approval on the Mac, it offers Direct on Android only if it is at least 20% faster. Decline to resume on LAN.

Direct can interrupt internet access, including wireless ADB. Android 15 and newer can use the Mac’s IPv4 address from the group’s client list; otherwise discovery uses a UDP hint and may require macOS Local Network access. A VPN that blocks local connections can prevent Direct. Perebros does not change VPN settings.

macOS may need Location Services to identify the previous Wi-Fi. Perebros lets the temporary group close and waits for the previous Wi-Fi to reconnect, without overriding a different network you selected. Reconnect from the Mac Wi-Fi menu if needed.

## More with this Mac

- **Folder sync** — choose a local Android folder and tap **Sync now**. The app shows the matching `~/Perebros/Sync/<device-id>` folder on the Mac. Changes copy both ways. Conflicts keep both versions. Deleting a file on just one side does not delete it on the other: the next sync can copy it back. Disable sync before removing files on both sides. Periodic Wi-Fi sync is optional and scheduled by Android.
- **Photo backup & document scanner** — grant access only to the photos and videos you want backed up. Android also asks for access to original media so it can preserve embedded location metadata. Originals go to `~/Downloads/Perebros/Photos/<device-id>/YYYY-MM` on the Mac. Scans can be reviewed and sent as PDF files.
- **Share a phone folder with Finder** — choose a folder, allow notifications and start sharing. In Finder, press **⌘K** and enter the address shown on the phone. Connect as Guest. The address works only on the paired Mac; keep it private. Sharing is read-only by default. Write access allows new files and folders, not overwrites or deletions. Eject the drive and tap **Stop sharing** when finished.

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
