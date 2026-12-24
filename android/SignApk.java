import com.android.apksig.ApkSigner;
import com.android.apksig.ApkVerifier;
import java.io.File;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.KeyStore;
import java.security.cert.X509Certificate;
import java.time.LocalDateTime;
import java.util.List;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;
import java.util.zip.ZipOutputStream;

class SignApk {
    private static final String RESOURCES = "resources.arsc";
    private static final LocalDateTime ZIP_TIME = LocalDateTime.of(2000, 1, 1, 0, 0);

    private static void copy(ZipFile source, ZipEntry entry, ZipOutputStream output, boolean stored) throws Exception {
        var copy = new ZipEntry(entry.getName());
        copy.setTimeLocal(ZIP_TIME);
        if (stored) {
            copy.setMethod(ZipEntry.STORED);
            copy.setSize(entry.getSize());
            copy.setCompressedSize(entry.getSize());
            copy.setCrc(entry.getCrc());
        }
        output.putNextEntry(copy);
        try (var input = source.getInputStream(entry)) { input.transferTo(output); }
        output.closeEntry();
    }

    private static void pack(File base, File dex, Path apk) throws Exception {
        try (var manifest = new ZipFile(base); var classes = new ZipFile(dex);
             var output = new ZipOutputStream(Files.newOutputStream(apk))) {
            // First entry: 30-byte ZIP header + 14-byte name + no extras = aligned to four bytes.
            copy(manifest, manifest.getEntry(RESOURCES), output, true);
            for (var entry : manifest.stream().toList()) {
                if (!entry.getName().equals(RESOURCES)) copy(manifest, entry, output, false);
            }
            for (var entry : classes.stream().toList()) copy(classes, entry, output, false);
        }
    }

    private static void checkResources(Path apk) throws Exception {
        try (var input = Files.newInputStream(apk)) {
            var header = ByteBuffer.wrap(input.readNBytes(30)).order(ByteOrder.LITTLE_ENDIAN);
            int name = Short.toUnsignedInt(header.getShort(26));
            int extra = Short.toUnsignedInt(header.getShort(28));
            if (header.getInt(0) != 0x04034b50 || header.getShort(8) != ZipEntry.STORED
                || (30 + name + extra) % 4 != 0
                || !RESOURCES.equals(new String(input.readNBytes(name), StandardCharsets.US_ASCII))) {
                throw new IllegalStateException("APK resources.arsc must be stored and aligned to four bytes");
            }
            System.out.println("Signed APK: resources.arsc stored, data offset " + (30 + name + extra));
        }
    }
    public static void main(String[] args) throws Exception {
        // Only for the locally generated debug signing key.
        var password = "android".toCharArray();
        var store = KeyStore.getInstance(Path.of(args[0]).toFile(), password);
        var entry = (KeyStore.PrivateKeyEntry) store.getEntry("perebrosdebug", new KeyStore.PasswordProtection(password));
        var config = new ApkSigner.SignerConfig.Builder("perebrosdebug", entry.getPrivateKey(),
            List.of((X509Certificate) entry.getCertificate())).build();
        var apk = new File(args[3]);
        var unsigned = Files.createTempFile(apk.toPath().getParent(), "unsigned-", ".apk");
        try {
            pack(new File(args[1]), new File(args[2]), unsigned);
            new ApkSigner.Builder(List.of(config)).setInputApk(unsigned.toFile()).setOutputApk(apk)
                .setMinSdkVersion(29).setV1SigningEnabled(false).setV2SigningEnabled(true).setV3SigningEnabled(true)
                .setV4SigningEnabled(false).build().sign();
            var verification = new ApkVerifier.Builder(apk).build().verify();
            if (!verification.isVerified()) throw new IllegalStateException(verification.getErrors().toString());
            checkResources(apk.toPath());
        } finally {
            Files.deleteIfExists(unsigned);
        }
    }
}
