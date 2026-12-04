package io.openidea.mybatis.agent;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.Map;

/**
 * Self-tests for the OpenIDEA MyBatis Runtime SQL Probe Agent.
 */
public final class AgentSelfTest {

    public static void main(String[] args) throws Exception {
        testPortRangeParsing();
        testRingBufferLogBinding();
        testHttpEndpoints();
        System.out.println("AgentSelfTest: ALL PASSED");
    }

    private static void testPortRangeParsing() {
        int[] r = MyBatisProbeAgent.parsePortRange("ports=47491-47498");
        assertEq(47491, r[0], "start port");
        assertEq(47498, r[1], "end port");
    }

    private static void testRingBufferLogBinding() {
        SqlLogRingBuffer buffer = new SqlLogRingBuffer(16);
        buffer.onLogLine("2026-12-04 10:00:00 DEBUG ==>  Preparing: SELECT id, name FROM sys_user WHERE id = ? AND status = ? AND note = ?");
        buffer.onLogLine("2026-12-04 10:00:00 DEBUG ==> Parameters: 42(Long), ACTIVE(String), hello, world(1)(String)");
        buffer.onLogLine("2026-12-04 10:00:00 DEBUG <==      Total: 1");

        List<Map<String, Object>> snap = buffer.snapshot(10);
        assertEq(1, snap.size(), "captured count");
        Map<String, Object> item = snap.get(0);
        assertEq("SELECT id, name FROM sys_user WHERE id = 42 AND status = 'ACTIVE' AND note = 'hello, world(1)'",
                item.get("executableSql"), "bound executable SQL");
        assertEq(1, item.get("totalRows"), "total rows");
    }

    private static void testHttpEndpoints() throws Exception {
        SqlLogRingBuffer buffer = new SqlLogRingBuffer(16);
        buffer.onLogLine("==>  Preparing: SELECT 1");
        buffer.onLogLine("==> Parameters: ");
        ProbeHttpServer server = ProbeHttpServer.start(47510, 47520, buffer);
        try {
            int port = server.getPort();
            String health = get("http://127.0.0.1:" + port + "/health");
            if (!health.contains("\"status\":\"UP\"")) {
                throw new AssertionError("Unexpected /health response: " + health);
            }
            String logs = get("http://127.0.0.1:" + port + "/sql-logs");
            if (!logs.contains("SELECT 1")) {
                throw new AssertionError("Unexpected /sql-logs response: " + logs);
            }
            int deniedStatus = post("http://127.0.0.1:" + port + "/sql-logs/clear", false);
            assertEq(403, deniedStatus, "clear without header must return 403");
            int okStatus = post("http://127.0.0.1:" + port + "/sql-logs/clear", true);
            assertEq(200, okStatus, "clear with header must return 200");
            assertEq(0, buffer.size(), "buffer cleared");
        } finally {
            server.stop();
        }
    }

    private static String get(String urlStr) throws Exception {
        HttpURLConnection conn = (HttpURLConnection) new URL(urlStr).openConnection();
        conn.setRequestMethod("GET");
        BufferedReader reader = new BufferedReader(new InputStreamReader(conn.getInputStream(), StandardCharsets.UTF_8));
        StringBuilder sb = new StringBuilder();
        String line;
        while ((line = reader.readLine()) != null) sb.append(line);
        reader.close();
        return sb.toString();
    }

    private static int post(String urlStr, boolean withHeader) throws Exception {
        HttpURLConnection conn = (HttpURLConnection) new URL(urlStr).openConnection();
        conn.setRequestMethod("POST");
        if (withHeader) {
            conn.setRequestProperty("X-OpenIDEA-MyBatis", "1");
        }
        return conn.getResponseCode();
    }

    private static void assertEq(Object expected, Object actual, String msg) {
        if (expected == null ? actual != null : !expected.equals(actual)) {
            throw new AssertionError(msg + ": expected=" + expected + ", actual=" + actual);
        }
    }
}
