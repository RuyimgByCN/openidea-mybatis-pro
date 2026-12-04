package io.openidea.mybatis.agent;

import java.io.ByteArrayOutputStream;
import java.io.FilterOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.io.PrintStream;
import java.lang.instrument.Instrumentation;
import java.nio.charset.StandardCharsets;
import java.util.logging.Handler;
import java.util.logging.LogRecord;
import java.util.logging.Logger;

/**
 * Pure-JDK Java agent loaded by OpenIDEA when running MyBatis / Spring Boot applications.
 * Captures MyBatis Preparing/Parameters console output via non-invasive stream tee & JUL handler
 * and exposes them on a loopback-only HTTP server without disrupting application startup.
 */
public final class MyBatisProbeAgent {

    private static final int DEFAULT_START_PORT = 47491;
    private static final int DEFAULT_END_PORT = 47498;

    private MyBatisProbeAgent() {}

    public static void premain(String agentArgs, Instrumentation inst) {
        try {
            final SqlLogRingBuffer buffer = new SqlLogRingBuffer(200);
            installStdoutTee(buffer);
            installJulHandler(buffer);

            final int[] range = parsePortRange(agentArgs);
            Thread starter = new Thread(new Runnable() {
                @Override
                public void run() {
                    try {
                        final ProbeHttpServer server = ProbeHttpServer.start(range[0], range[1], buffer);
                        Runtime.getRuntime().addShutdownHook(new Thread(new Runnable() {
                            @Override
                            public void run() {
                                server.stop();
                            }
                        }, "openidea-mybatis-probe-shutdown"));
                    } catch (Throwable ignored) {}
                }
            }, "openidea-mybatis-probe-starter");
            starter.setDaemon(true);
            starter.start();
        } catch (Throwable ignored) {
            // Never disrupt user application startup.
        }
    }

    private static void installStdoutTee(final SqlLogRingBuffer buffer) {
        try {
            final PrintStream originalOut = System.out;
            System.setOut(new PrintStream(new LineTeeOutputStream(originalOut, buffer), true, "UTF-8"));
        } catch (Throwable ignored) {}
    }

    private static void installJulHandler(final SqlLogRingBuffer buffer) {
        try {
            Logger root = Logger.getLogger("");
            root.addHandler(new Handler() {
                @Override
                public void publish(LogRecord record) {
                    if (record != null && record.getMessage() != null) {
                        buffer.onLogLine(record.getMessage());
                    }
                }
                @Override
                public void flush() {}
                @Override
                public void close() {}
            });
        } catch (Throwable ignored) {}
    }

    static int[] parsePortRange(String agentArgs) {
        int start = DEFAULT_START_PORT;
        int end = DEFAULT_END_PORT;
        if (agentArgs != null && !agentArgs.trim().isEmpty()) {
            for (String part : agentArgs.split(",")) {
                String p = part.trim();
                if (p.startsWith("ports=")) {
                    String val = p.substring("ports=".length()).trim();
                    int dash = val.indexOf('-');
                    try {
                        if (dash > 0) {
                            int a = Integer.parseInt(val.substring(0, dash).trim());
                            int b = Integer.parseInt(val.substring(dash + 1).trim());
                            if (a >= 1024 && b <= 65535 && a <= b) {
                                start = a;
                                end = b;
                            }
                        } else {
                            int single = Integer.parseInt(val);
                            if (single >= 1024 && single <= 65535) {
                                start = single;
                                end = single;
                            }
                        }
                    } catch (NumberFormatException ignored) {}
                }
            }
        }
        return new int[]{start, end};
    }

    private static final class LineTeeOutputStream extends FilterOutputStream {
        private final SqlLogRingBuffer buffer;
        private final ByteArrayOutputStream lineBuf = new ByteArrayOutputStream(256);

        LineTeeOutputStream(OutputStream out, SqlLogRingBuffer buffer) {
            super(out);
            this.buffer = buffer;
        }

        @Override
        public synchronized void write(int b) throws IOException {
            out.write(b);
            captureByte((byte) b);
        }

        @Override
        public synchronized void write(byte[] b, int off, int len) throws IOException {
            out.write(b, off, len);
            for (int i = off; i < off + len; i++) {
                captureByte(b[i]);
            }
        }

        private void captureByte(byte b) {
            if (b == '\n') {
                String line = new String(lineBuf.toByteArray(), StandardCharsets.UTF_8);
                lineBuf.reset();
                buffer.onLogLine(line.trim());
            } else if (b != '\r' && lineBuf.size() < 16384) {
                lineBuf.write(b);
            }
        }
    }
}
