package io.openidea.mybatis.agent;

import com.sun.net.httpserver.Headers;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpHandler;
import com.sun.net.httpserver.HttpServer;

import java.io.IOException;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ThreadFactory;

/**
 * Loopback-only HTTP server exposing captured MyBatis SQL logs to OpenIDEA.
 */
final class ProbeHttpServer {

    private final HttpServer server;
    private final int port;
    private final SqlLogRingBuffer buffer;
    private final ExecutorService executor;

    private ProbeHttpServer(HttpServer server, int port, SqlLogRingBuffer buffer, ExecutorService executor) {
        this.server = server;
        this.port = port;
        this.buffer = buffer;
        this.executor = executor;
    }

    static ProbeHttpServer start(int startPort, int endPort, SqlLogRingBuffer buffer) throws IOException {
        InetAddress loopback = InetAddress.getByName("127.0.0.1");
        IOException lastErr = null;
        for (int p = startPort; p <= endPort; p++) {
            try {
                HttpServer server = HttpServer.create(new InetSocketAddress(loopback, p), 16);
                ExecutorService executor = Executors.newSingleThreadExecutor(new ThreadFactory() {
                    @Override
                    public Thread newThread(Runnable r) {
                        Thread t = new Thread(r, "openidea-mybatis-probe-http");
                        t.setDaemon(true);
                        return t;
                    }
                });
                ProbeHttpServer wrapper = new ProbeHttpServer(server, p, buffer, executor);
                wrapper.registerRoutes();
                server.setExecutor(executor);
                server.start();
                return wrapper;
            } catch (IOException ex) {
                lastErr = ex;
            }
        }
        throw lastErr != null ? lastErr : new IOException("No available loopback port in range");
    }

    int getPort() {
        return port;
    }

    void stop() {
        server.stop(0);
        executor.shutdownNow();
    }

    private void registerRoutes() {
        server.createContext("/health", new HttpHandler() {
            @Override
            public void handle(HttpExchange exchange) throws IOException {
                if (!"GET".equalsIgnoreCase(exchange.getRequestMethod())) {
                    sendJson(exchange, 405, errorMap("Method not allowed"));
                    return;
                }
                Map<String, Object> body = new LinkedHashMap<String, Object>();
                body.put("status", "UP");
                body.put("agent", "openidea-mybatis-agent");
                body.put("port", port);
                body.put("capturedCount", buffer.size());
                sendJson(exchange, 200, body);
            }
        });

        server.createContext("/sql-logs", new HttpHandler() {
            @Override
            public void handle(HttpExchange exchange) throws IOException {
                if (!"GET".equalsIgnoreCase(exchange.getRequestMethod())) {
                    sendJson(exchange, 405, errorMap("Method not allowed"));
                    return;
                }
                Map<String, Object> body = new LinkedHashMap<String, Object>();
                body.put("port", port);
                body.put("entries", buffer.snapshot(100));
                sendJson(exchange, 200, body);
            }
        });

        server.createContext("/sql-logs/clear", new HttpHandler() {
            @Override
            public void handle(HttpExchange exchange) throws IOException {
                if (!"POST".equalsIgnoreCase(exchange.getRequestMethod())) {
                    sendJson(exchange, 405, errorMap("Method not allowed"));
                    return;
                }
                Headers reqHeaders = exchange.getRequestHeaders();
                String marker = reqHeaders.getFirst("X-OpenIDEA-MyBatis");
                if (!"1".equals(marker)) {
                    sendJson(exchange, 403, errorMap("Missing X-OpenIDEA-MyBatis: 1 header"));
                    return;
                }
                buffer.clear();
                Map<String, Object> body = new LinkedHashMap<String, Object>();
                body.put("cleared", true);
                sendJson(exchange, 200, body);
            }
        });
    }

    private static Map<String, Object> errorMap(String message) {
        Map<String, Object> m = new LinkedHashMap<String, Object>();
        m.put("error", message);
        return m;
    }

    private static void sendJson(HttpExchange exchange, int status, Map<String, Object> payload) throws IOException {
        byte[] bytes = JsonWriter.toJson(payload).getBytes(StandardCharsets.UTF_8);
        Headers headers = exchange.getResponseHeaders();
        headers.set("Content-Type", "application/json; charset=utf-8");
        headers.set("Cache-Control", "no-store");
        exchange.sendResponseHeaders(status, bytes.length);
        OutputStream os = exchange.getResponseBody();
        try {
            os.write(bytes);
        } finally {
            os.close();
        }
    }
}
