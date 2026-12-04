package io.openidea.mybatis.agent;

import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Thread-safe bounded ring buffer that captures MyBatis Preparing/Parameters/Total log lines
 * and pairs them into executable SQL records while masking sensitive credentials.
 */
final class SqlLogRingBuffer {

    private static final Pattern PREP_PATTERN = Pattern.compile("(?:==>\\s*)?Preparing:\\s*(.+)$");
    private static final Pattern PARAM_PATTERN = Pattern.compile("(?:==>\\s*)?Parameters:\\s*(.*)$");
    private static final Pattern TOTAL_PATTERN = Pattern.compile("(?:<==\\s*)?(?:Total|Updates):\\s*(\\d+)");
    private static final Pattern SENSITIVE_KEY = Pattern.compile(
            "(?i)(password|passwd|secret|token|apikey|api_key|credential|private_key)");

    static final class CapturedSql {
        final long id;
        final long timestampMs;
        final String threadName;
        final String preparing;
        final String rawParameters;
        final String executableSql;
        final Integer totalRows;

        CapturedSql(long id, long timestampMs, String threadName, String preparing,
                    String rawParameters, String executableSql, Integer totalRows) {
            this.id = id;
            this.timestampMs = timestampMs;
            this.threadName = threadName;
            this.preparing = preparing;
            this.rawParameters = rawParameters;
            this.executableSql = executableSql;
            this.totalRows = totalRows;
        }

        Map<String, Object> toMap() {
            Map<String, Object> m = new LinkedHashMap<String, Object>();
            m.put("id", id);
            m.put("timestampMs", timestampMs);
            m.put("thread", threadName);
            m.put("preparing", preparing);
            m.put("parameters", rawParameters);
            m.put("executableSql", executableSql);
            m.put("totalRows", totalRows);
            return m;
        }
    }

    private final int capacity;
    private final List<CapturedSql> entries = new ArrayList<CapturedSql>();
    private final Map<String, String> pendingPreparingByThread = new LinkedHashMap<String, String>();
    private long seq = 1;

    SqlLogRingBuffer(int capacity) {
        this.capacity = Math.max(16, capacity);
    }

    synchronized void onLogLine(String line) {
        if (line == null || line.isEmpty()) return;
        String thread = Thread.currentThread().getName();

        Matcher prep = PREP_PATTERN.matcher(line);
        if (prep.find()) {
            String sql = prep.group(1).trim();
            pendingPreparingByThread.put(thread, sql);
            return;
        }

        Matcher param = PARAM_PATTERN.matcher(line);
        if (param.find()) {
            String pendingSql = pendingPreparingByThread.remove(thread);
            if (pendingSql == null && !pendingPreparingByThread.isEmpty()) {
                String firstKey = pendingPreparingByThread.keySet().iterator().next();
                pendingSql = pendingPreparingByThread.remove(firstKey);
            }
            if (pendingSql != null) {
                String rawParams = param.group(1).trim();
                String executable = bindParameters(pendingSql, rawParams);
                addEntry(new CapturedSql(
                        seq++,
                        System.currentTimeMillis(),
                        thread,
                        pendingSql,
                        maskSensitiveParams(rawParams),
                        maskSensitiveSql(executable),
                        null
                ));
            }
            return;
        }

        Matcher total = TOTAL_PATTERN.matcher(line);
        if (total.find() && !entries.isEmpty()) {
            int lastIdx = entries.size() - 1;
            CapturedSql last = entries.get(lastIdx);
            if (last.totalRows == null) {
                try {
                    int count = Integer.parseInt(total.group(1));
                    entries.set(lastIdx, new CapturedSql(
                            last.id,
                            last.timestampMs,
                            last.threadName,
                            last.preparing,
                            last.rawParameters,
                            last.executableSql,
                            count
                    ));
                } catch (NumberFormatException ignored) {}
            }
        }
    }

    private void addEntry(CapturedSql item) {
        if (entries.size() >= capacity) {
            entries.remove(0);
        }
        entries.add(item);
    }

    synchronized List<Map<String, Object>> snapshot(int limit) {
        int size = entries.size();
        int take = Math.min(Math.max(1, limit), size);
        List<Map<String, Object>> out = new ArrayList<Map<String, Object>>(take);
        for (int i = size - take; i < size; i++) {
            out.add(entries.get(i).toMap());
        }
        return out;
    }

    synchronized void clear() {
        entries.clear();
        pendingPreparingByThread.clear();
    }

    synchronized int size() {
        return entries.size();
    }

    static String bindParameters(String sql, String rawParams) {
        if (rawParams == null || rawParams.trim().isEmpty()) {
            return sql;
        }
        List<String> formatted = parseFormattedParams(rawParams);
        if (formatted.isEmpty()) {
            return sql;
        }
        StringBuilder out = new StringBuilder(sql.length() + 64);
        int idx = 0;
        boolean inSingleQuote = false;
        for (int i = 0; i < sql.length(); i++) {
            char c = sql.charAt(i);
            if (c == '\'') {
                if (inSingleQuote && i + 1 < sql.length() && sql.charAt(i + 1) == '\'') {
                    out.append("''");
                    i++;
                    continue;
                }
                inSingleQuote = !inSingleQuote;
                out.append(c);
            } else if (c == '?' && !inSingleQuote && idx < formatted.size()) {
                out.append(formatted.get(idx++));
            } else {
                out.append(c);
            }
        }
        return out.toString();
    }

    static List<String> parseFormattedParams(String rawParams) {
        List<String> tokens = splitParamTokens(rawParams);
        List<String> out = new ArrayList<String>(tokens.size());
        for (String token : tokens) {
            out.add(formatSingleParam(token.trim()));
        }
        return out;
    }

    private static List<String> splitParamTokens(String raw) {
        List<String> result = new ArrayList<String>();
        String s = raw.trim();
        if (s.isEmpty()) return result;

        int start = 0;
        int i = 0;
        while (i < s.length()) {
            if (s.charAt(i) == ',' && i + 1 < s.length() && s.charAt(i + 1) == ' ') {
                String candidate = s.substring(start, i).trim();
                if (isCompleteTypedParam(candidate)) {
                    result.add(candidate);
                    start = i + 2;
                    i += 2;
                    continue;
                }
            }
            i++;
        }
        if (start <= s.length()) {
            String tail = s.substring(start).trim();
            if (!tail.isEmpty()) {
                result.add(tail);
            }
        }
        return result;
    }

    private static boolean isCompleteTypedParam(String token) {
        if ("null".equalsIgnoreCase(token)) return true;
        if (!token.endsWith(")")) return false;
        int open = token.lastIndexOf('(');
        if (open <= 0) return false;
        String typeName = token.substring(open + 1, token.length() - 1).trim();
        return !typeName.isEmpty() && typeName.matches("[A-Za-z0-9_.$]+");
    }

    private static String formatSingleParam(String token) {
        if (token.isEmpty() || "null".equalsIgnoreCase(token)) {
            return "NULL";
        }
        if (token.endsWith(")")) {
            int open = token.lastIndexOf('(');
            if (open > 0) {
                String value = token.substring(0, open);
                String type = token.substring(open + 1, token.length() - 1).toLowerCase(Locale.ROOT);
                if (type.contains("int") || type.equals("long") || type.equals("short")
                        || type.equals("byte") || type.equals("double") || type.equals("float")
                        || type.equals("bigdecimal") || type.equals("biginteger")) {
                    return value.trim();
                }
                if (type.equals("boolean")) {
                    return value.trim().toLowerCase(Locale.ROOT);
                }
                return "'" + value.replace("'", "''") + "'";
            }
        }
        return "'" + token.replace("'", "''") + "'";
    }

    static String maskSensitiveParams(String raw) {
        if (raw == null || raw.isEmpty()) return raw;
        if (SENSITIVE_KEY.matcher(raw).find()) {
            return "[masked-sensitive-params]";
        }
        return raw;
    }

    static String maskSensitiveSql(String sql) {
        if (sql == null) return "";
        return sql.replaceAll(
                "(?i)(password|passwd|secret|token|api_key)\\s*=\\s*'[^']*'",
                "$1 = '***'"
        );
    }

    static List<String> sanitizeSystemProperties() {
        return Collections.emptyList();
    }
}
