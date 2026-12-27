package io.github.hafijbge.meshdrop.engine.app;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;

import java.io.IOException;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import org.junit.Test;

public class UpdatesTest {
    @Test
    public void asksTheServerAndThenGitHub() throws IOException {
        List<String> asked = new ArrayList<>();
        Map<String, Object> a = Updates.latest(url -> {
            asked.add(url);
            return "{\"tag_name\":\"v1.2.0\"}";
        });
        assertEquals(Map.of("release", Map.of("tag_name", "v1.2.0")), a);
        assertEquals(Updates.SOURCES.subList(0, 1), asked);

        for (String bad : new String[] {null, "<html>", "{\"error\":\"try GitHub\"}"}) {
            asked.clear();
            Updates.latest(url -> {
                asked.add(url);
                if (url.startsWith("https://api.github.com/repos/Hafij-DEU/Reefora-Drop/")) return "{\"tag_name\":\"v1.2.0\"}";
                if (bad == null) throw new IOException("offline");
                return bad;
            });
            assertEquals(Updates.SOURCES, asked);
        }
        assertThrows(IOException.class, () -> Updates.latest(url -> "[]"));
    }

    private static final String FILES = "https://github.com/Hafij-DEU/Reefora-Drop/releases/download/v1.2.0/";

    private static Map<String, Object> asset(String url, Object digest) {
        Map<String, Object> m = new java.util.HashMap<>();
        m.put("browser_download_url", url);
        m.put("digest", digest);
        return m;
    }

    private static String sha256(String text) throws Exception {
        StringBuilder hex = new StringBuilder();
        for (byte b : java.security.MessageDigest.getInstance("SHA-256").digest(text.getBytes("UTF-8"))) hex.append(String.format("%02x", b));
        return hex.toString();
    }

    @Test
    public void takesOnlyItsOwnApkWithAChecksum() throws Exception {
        String sha = "sha256:" + sha256("the package");
        Updates.Apk apk = Updates.apk(Map.of("assets", List.of(asset(FILES + "x.deb", sha), asset(FILES + "MeshDrop-1.2.0.apk", sha))));
        assertEquals(FILES + "MeshDrop-1.2.0.apk", apk.url);
        assertEquals(sha256("the package"), apk.sha256);
        for (Map<String, Object> bad : List.of(asset(FILES + "x.apk", null), asset(FILES + "x.apk", "sha256:12"), asset("https://example.org/x.apk", sha), asset(FILES + "../../../../other/x.apk", sha), asset(FILES + "x.apk?a.apk", sha))) {
            assertNull(Updates.apk(Map.of("assets", List.of(bad))));
        }
        assertNull(Updates.apk(Map.of("prerelease", true, "assets", List.of(asset(FILES + "x.apk", sha)))));
        assertNull(Updates.apk(Map.of()));
    }

    @Test
    public void keepsOnlyADownloadThatMatchesItsChecksum() throws Exception {
        java.io.File dir = new java.io.File(java.nio.file.Files.createTempDirectory("update").toFile(), "update");
        Updates.Apk apk = new Updates.Apk(FILES + "x.apk", sha256("the package"));
        List<Integer> percents = new ArrayList<>();
        List<String> asked = new ArrayList<>();
        assertThrows(IOException.class, () -> Updates.download(apk, dir, percents::add, (url, size) -> new java.io.ByteArrayInputStream("something else".getBytes())));
        assertEquals(0, dir.list().length);
        Updates.Open right = (url, size) -> {
            asked.add(url);
            size[0] = 11;
            return new java.io.ByteArrayInputStream("the package".getBytes());
        };
        java.io.File file = Updates.download(apk, dir, percents::add, right);
        assertEquals("the package", new String(java.nio.file.Files.readAllBytes(file.toPath())));
        assertEquals(Integer.valueOf(100), percents.get(percents.size() - 1));
        assertEquals(file, Updates.download(apk, dir, percents::add, right)); // still there: no second download
        assertEquals(List.of(FILES + "x.apk"), asked);
        assertEquals(file, Updates.download(new Updates.Apk(FILES + "x.apk", sha256("newer")), dir, percents::add, (url, size) -> new java.io.ByteArrayInputStream("newer".getBytes())));
        assertEquals("newer", new String(java.nio.file.Files.readAllBytes(file.toPath())));
    }

    @Test
    public void waitsForRunningTransfers() {
        assertNull(Updates.transferRunning(Map.of("transfers", List.of(Map.of("status", "done"), Map.of("status", "waiting"))), List.of(Map.of("status", "paused"))));
        assertNotNull(Updates.transferRunning(Map.of("transfers", List.of(Map.of("status", "receiving"))), List.of()));
        assertNotNull(Updates.transferRunning(Map.of("backup", Map.of("running", true)), List.of()));
        assertNotNull(Updates.transferRunning(Map.of("sync", Map.of("folders", List.of(Map.of("partners", List.of(Map.of("syncing", true)))))), List.of()));
        assertNotNull(Updates.transferRunning(Map.of(), List.of(Map.of("status", "active"))));
    }
}
