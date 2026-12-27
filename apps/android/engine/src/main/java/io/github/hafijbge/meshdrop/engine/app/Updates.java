package io.github.hafijbge.meshdrop.engine.app;

import io.github.hafijbge.meshdrop.engine.util.Json;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.function.IntConsumer;

/**
 * The newest release and its APK, for the update pop-up. The page decides whether it is newer and shows it
 * (shared/update.ts); the APK is downloaded here and handed to Android's own install screen.
 */
public final class Updates {
    private static final String PATH = "/repos/Hafij-DEU/Reefora-Drop/releases/latest";
    /** The developer's server first: it asks GitHub with its own key. Then GitHub itself. */
    static final List<String> SOURCES = Arrays.asList("https://app-counter.hafijbd.workers.dev/v1/github" + PATH, "https://api.github.com" + PATH);
    private static final int MOST = 4 * 1024 * 1024;
    /** A release's files are taken from here only. */
    private static final String FILES = "https://github.com/Hafij-DEU/Reefora-Drop/releases/download/";

    interface Fetch {
        String get(String url) throws IOException;
    }

    interface Open {
        /** The file at `url`; its size goes into size[0] when it is known. */
        InputStream open(String url, long[] size) throws IOException;
    }

    /** The APK of a release: where it is and its SHA-256. */
    static final class Apk {
        final String url;
        final String sha256;

        Apk(String url, String sha256) {
            this.url = url;
            this.sha256 = sha256;
        }
    }

    private static volatile Apk found;

    private Updates() {}

    /** {release: GitHub's answer, installable: it has an APK with a checksum}. */
    public static Map<String, Object> latest() throws IOException {
        Map<String, Object> answer = new java.util.LinkedHashMap<>(latest(Updates::get));
        found = apk((Map<?, ?>) answer.get("release"));
        answer.put("installable", found != null);
        return answer;
    }

    /** The release's APK, or null: only the app's own release files, and only with a checksum. */
    static Apk apk(Map<?, ?> release) {
        Object assets = release.get("assets");
        if (!(assets instanceof List) || Boolean.TRUE.equals(release.get("draft")) || Boolean.TRUE.equals(release.get("prerelease"))) return null;
        for (Object a : (List<?>) assets) {
            if (!(a instanceof Map)) continue;
            String url = String.valueOf(((Map<?, ?>) a).get("browser_download_url"));
            String digest = String.valueOf(((Map<?, ?>) a).get("digest")).toLowerCase(java.util.Locale.ROOT);
            if (url.startsWith(FILES) && url.endsWith(".apk") && !url.contains("..") && !url.contains("?") && !url.contains("#") && digest.matches("sha256:[0-9a-f]{64}")) {
                return new Apk(url, digest.substring(7));
            }
        }
        return null;
    }

    /** Why an update has to wait: it would end a transfer that is running. null: nothing runs. (shared/update.ts does the same.) */
    public static String transferRunning(Map<?, ?> state, List<? extends Map<?, ?>> drive) {
        for (Object t : list(state.get("transfers"))) {
            if (Arrays.asList("preparing", "sending", "receiving").contains(((Map<?, ?>) t).get("status"))) return "Files are being sent or received. Update when that is finished.";
        }
        boolean sync = state.get("backup") instanceof Map && Boolean.TRUE.equals(((Map<?, ?>) state.get("backup")).get("running"));
        if (state.get("sync") instanceof Map) {
            for (Object f : list(((Map<?, ?>) state.get("sync")).get("folders"))) {
                for (Object p : list(((Map<?, ?>) f).get("partners"))) sync |= Boolean.TRUE.equals(((Map<?, ?>) p).get("syncing"));
            }
        }
        if (sync) return "A folder sync or photo backup is running. Update when that is finished.";
        for (Map<?, ?> t : drive) if ("active".equals(t.get("status"))) return "Google Drive is transferring files. Wait for it or pause it, then update.";
        return null;
    }

    private static List<?> list(Object x) {
        return x instanceof List ? (List<?>) x : Collections.emptyList();
    }

    /** Downloads the APK that latest() found into `dir` and compares its checksum; `progress` gets percents. */
    public static File download(File dir, IntConsumer progress) throws IOException {
        Apk apk = found;
        if (apk == null) throw new IOException("There is no package to install.");
        return download(apk, dir, progress, Updates::open);
    }

    static File download(Apk apk, File dir, IntConsumer progress, Open from) throws IOException {
        File file = new File(dir, "update.apk");
        // checked before: allowing installs can restart the app, and the second press needs no second download
        if (file.isFile() && apk.sha256.equals(copy(new FileInputStream(file), null, 0, p -> {}))) return file;
        dir.mkdirs();
        long[] size = {0};
        InputStream in = from.open(apk.url, size);
        String sha256 = copy(in, new FileOutputStream(file), size[0], progress);
        if (apk.sha256.equals(sha256)) return file;
        file.delete();
        throw new IOException("The download does not match its checksum, so it was not installed.");
    }

    /** Copies `in` to `out` (null: nowhere) and closes both; the SHA-256 of what went through. */
    private static String copy(InputStream in, OutputStream out, long size, IntConsumer progress) throws IOException {
        try (InputStream i = in; OutputStream o = out) {
            MessageDigest hash = MessageDigest.getInstance("SHA-256");
            byte[] b = new byte[128 * 1024];
            long done = 0;
            int shown = -1;
            for (int n; (n = i.read(b)) > 0; ) {
                hash.update(b, 0, n);
                if (o != null) o.write(b, 0, n);
                done += n;
                int percent = size > 0 ? (int) Math.min(100, done * 100 / size) : 0;
                if (percent != shown) progress.accept(shown = percent);
            }
            StringBuilder hex = new StringBuilder();
            for (byte x : hash.digest()) hex.append(String.format("%02x", x));
            return hex.toString();
        } catch (NoSuchAlgorithmException e) {
            throw new IOException(e);
        }
    }

    private static InputStream open(String url, long[] size) throws IOException {
        HttpURLConnection c = (HttpURLConnection) new URL(url).openConnection();
        c.setConnectTimeout(15_000);
        c.setReadTimeout(60_000);
        c.setRequestProperty("User-Agent", "reefora-update");
        int code = c.getResponseCode();
        if (code != 200) {
            c.disconnect();
            throw new IOException("HTTP " + code);
        }
        size[0] = c.getContentLengthLong();
        return c.getInputStream();
    }

    static Map<String, Object> latest(Fetch fetch) throws IOException {
        IOException error = null;
        for (String url : SOURCES) {
            try {
                Object release = Json.parse(fetch.get(url));
                if (release instanceof Map && ((Map<?, ?>) release).get("tag_name") instanceof String) return Collections.singletonMap("release", release);
                error = new IOException("no release found");
            } catch (IOException e) {
                error = e;
            } catch (Json.JsonException e) {
                error = new IOException(e);
            }
        }
        throw error;
    }

    private static String get(String url) throws IOException {
        HttpURLConnection c = (HttpURLConnection) new URL(url).openConnection();
        try {
            c.setConnectTimeout(15_000);
            c.setReadTimeout(15_000);
            c.setRequestProperty("Accept", "application/vnd.github+json");
            c.setRequestProperty("User-Agent", "reefora-update");
            if (c.getResponseCode() != 200) throw new IOException("HTTP " + c.getResponseCode());
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            try (InputStream in = c.getInputStream()) {
                byte[] b = new byte[16 * 1024];
                for (int n; (n = in.read(b)) > 0; ) {
                    out.write(b, 0, n);
                    if (out.size() > MOST) throw new IOException("too large");
                }
            }
            return new String(out.toByteArray(), StandardCharsets.UTF_8);
        } finally {
            c.disconnect();
        }
    }
}
