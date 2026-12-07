package com.br.remote_agent.files;

import com.br.remote_agent.security.AgentCredentials;
import com.br.remote_agent.ui.FileTransferConsentDialog;
import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.URI;
import java.net.URLEncoder;
import java.net.http.HttpClient;
import java.net.http.WebSocket;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.time.Duration;
import java.util.HexFormat;
import java.util.Map;
import java.util.Objects;
import java.util.UUID;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionStage;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Dedicated WebSocket client for the /ws/files/agent channel, isolated from screen frames.
 * Supports receiving files (with explicit consent & SHA-256 verification) and sending files.
 */
public final class AgentFileTransferHandler implements WebSocket.Listener {

    public static final int CHUNK_SIZE_BYTES = 64 * 1024; // 64 KB
    private static final long CHUNK_PACE_MS = 22L;        // ~45 chunks/s (< server 64/s rate limit)
    private static final int CONSENT_TIMEOUT_SECONDS = 30;

    private final URI fileServerUri;
    private final AgentCredentials credentials;
    private final Path destinationDir;
    private final HttpClient httpClient;
    private final ObjectMapper objectMapper = new ObjectMapper();
    private final StringBuilder incomingText = new StringBuilder();

    private final Map<UUID, IncomingTransfer> incomingTransfers = new ConcurrentHashMap<>();
    private final Map<UUID, OutgoingTransfer> outgoingTransfers = new ConcurrentHashMap<>();

    private final ExecutorService sendExecutor = Executors.newSingleThreadExecutor(r -> {
        Thread t = new Thread(r, "remote-agent-file-sender");
        t.setDaemon(true);
        return t;
    });

    private volatile WebSocket webSocket;
    private volatile UUID activeRemoteSessionId;

    public AgentFileTransferHandler(URI mainServerUri, AgentCredentials credentials) {
        this(deriveFileServerUri(mainServerUri), credentials, defaultDestinationDir());
    }

    public AgentFileTransferHandler(URI fileServerUri, AgentCredentials credentials, Path destinationDir) {
        this.fileServerUri = Objects.requireNonNull(fileServerUri, "fileServerUri must not be null");
        this.credentials = Objects.requireNonNull(credentials, "credentials must not be null");
        this.destinationDir = Objects.requireNonNull(destinationDir, "destinationDir must not be null");
        this.httpClient = HttpClient.newBuilder()
                .connectTimeout(Duration.ofSeconds(10))
                .build();
    }

    public static Path defaultDestinationDir() {
        return Path.of(System.getProperty("user.home", "."), "Downloads", "RemoteDesktop");
    }

    public static URI deriveFileServerUri(URI mainServerUri) {
        String raw = mainServerUri.toString();
        if (raw.contains("/ws/agent")) {
            return URI.create(raw.replace("/ws/agent", "/ws/files/agent"));
        }
        return URI.create(raw.replaceAll("/+$", "") + "/ws/files/agent");
    }

    public synchronized void start(UUID remoteSessionId) {
        stop();
        this.activeRemoteSessionId = Objects.requireNonNull(remoteSessionId);

        URI handshakeUri = buildHandshakeUri();
        httpClient.newWebSocketBuilder()
                .connectTimeout(Duration.ofSeconds(10))
                .buildAsync(handshakeUri, this)
                .whenComplete((socket, error) -> {
                    if (error != null) {
                        System.err.println("File channel connection failed: " + error.getMessage());
                    } else {
                        this.webSocket = socket;
                    }
                });
    }

    public synchronized void stop() {
        this.activeRemoteSessionId = null;

        for (IncomingTransfer incoming : incomingTransfers.values()) {
            incoming.cleanupFailed();
        }
        incomingTransfers.clear();

        for (OutgoingTransfer outgoing : outgoingTransfers.values()) {
            outgoing.cancelled = true;
        }
        outgoingTransfers.clear();

        WebSocket socket = this.webSocket;
        this.webSocket = null;
        if (socket != null) {
            try {
                socket.sendClose(WebSocket.NORMAL_CLOSURE, "Session ended");
            } catch (Exception e) {
                socket.abort();
            }
        }
    }

    /**
     * Initiates a file upload from the Agent PC to the connected Client.
     */
    public void sendFile(Path file) {
        UUID sessionId = this.activeRemoteSessionId;
        if (sessionId == null || this.webSocket == null) {
            System.err.println("Cannot send file: file channel is not connected.");
            return;
        }
        if (file == null || !Files.isRegularFile(file)) {
            System.err.println("File does not exist: " + file);
            return;
        }

        String fileName = file.getFileName().toString();
        if (!isValidFileName(fileName)) {
            System.err.println("Invalid file name: " + fileName);
            return;
        }

        sendExecutor.submit(() -> {
            try {
                long fileSize = Files.size(file);
                if (fileSize <= 0) {
                    System.err.println("Cannot send empty file.");
                    return;
                }

                String sha256 = calculateSha256(file);
                UUID transferId = UUID.randomUUID();
                OutgoingTransfer outgoing = new OutgoingTransfer(transferId, file, fileSize, sha256);
                outgoingTransfers.put(transferId, outgoing);

                sendJson(Map.of(
                        "type", "FILE_TRANSFER_REQUEST",
                        "remoteSessionId", sessionId.toString(),
                        "transferId", transferId.toString(),
                        "fileName", fileName,
                        "fileSize", fileSize,
                        "sha256", sha256));
                System.out.println("Requested file upload to client: " + fileName);
            } catch (Exception e) {
                System.err.println("Error preparing file transfer: " + e.getMessage());
            }
        });
    }

    private URI buildHandshakeUri() {
        String base = fileServerUri.toString();
        char sep = base.contains("?") ? '&' : '?';
        String cid = URLEncoder.encode(credentials.computerId().toString(), StandardCharsets.UTF_8);
        String tok = URLEncoder.encode(credentials.agentToken(), StandardCharsets.UTF_8);
        return URI.create(base + sep + "computerId=" + cid + "&token=" + tok + "&agentToken=" + tok);
    }

    @Override
    public void onOpen(WebSocket socket) {
        this.webSocket = socket;
        UUID sessionId = this.activeRemoteSessionId;
        if (sessionId != null) {
            sendJson(Map.of(
                    "type", "FILE_CHANNEL_REGISTER",
                    "remoteSessionId", sessionId.toString()));
        }
        socket.request(1);
    }

    @Override
    public CompletionStage<?> onText(WebSocket socket, CharSequence data, boolean last) {
        String completeMessage = null;
        synchronized (incomingText) {
            incomingText.append(data);
            if (last) {
                completeMessage = incomingText.toString();
                incomingText.setLength(0);
            }
        }
        if (completeMessage != null) {
            handleTextMessage(completeMessage);
        }
        socket.request(1);
        return CompletableFuture.completedFuture(null);
    }

    @Override
    public CompletionStage<?> onBinary(WebSocket socket, ByteBuffer data, boolean last) {
        // Expecting complete binary frames (server relays <= 64 KB + 16 bytes)
        handleBinaryChunk(data);
        socket.request(1);
        return CompletableFuture.completedFuture(null);
    }

    @Override
    public CompletionStage<?> onClose(WebSocket socket, int statusCode, String reason) {
        if (this.webSocket == socket) {
            this.webSocket = null;
        }
        for (IncomingTransfer incoming : incomingTransfers.values()) {
            incoming.cleanupFailed();
        }
        incomingTransfers.clear();
        return CompletableFuture.completedFuture(null);
    }

    @Override
    public void onError(WebSocket socket, Throwable error) {
        System.err.println("File channel WebSocket error: " + error.getMessage());
    }

    private void handleTextMessage(String payload) {
        try {
            JsonNode json = objectMapper.readTree(payload);
            String type = json.path("type").asText();

            switch (type) {
                case "FILE_CHANNEL_READY" ->
                        System.out.println("File transfer channel ready.");
                case "FILE_TRANSFER_REQUEST" -> handleIncomingRequest(json);
                case "FILE_TRANSFER_ACCEPT" -> handleOutgoingAccepted(json);
                case "FILE_TRANSFER_REJECT" -> handleOutgoingRejected(json);
                case "FILE_TRANSFER_CANCEL" -> handleCancelled(json);
                case "FILE_TRANSFER_COMPLETE" -> handleIncomingComplete(json);
                case "ERROR" -> System.err.println("File channel error: " + json.path("message").asText());
                default -> System.out.println("Unhandled file message type: " + type);
            }
        } catch (Exception e) {
            System.err.println("Error processing file message: " + e.getMessage());
        }
    }

    private void handleIncomingRequest(JsonNode json) {
        UUID transferId = parseUuid(json.path("transferId").asText());
        String fileName = json.path("fileName").asText("");
        long fileSize = json.path("fileSize").asLong(-1);
        String expectedSha256 = json.path("sha256").asText("");

        if (transferId == null || !isValidFileName(fileName) || fileSize <= 0) {
            if (transferId != null) {
                rejectTransfer(transferId, "Invalid file metadata");
            }
            return;
        }

        FileTransferConsentDialog.requestConsent(
                        fileName,
                        fileSize,
                        expectedSha256,
                        destinationDir.toAbsolutePath().toString(),
                        CONSENT_TIMEOUT_SECONDS)
                .thenAccept(accepted -> {
                    if (!Boolean.TRUE.equals(accepted)) {
                        rejectTransfer(transferId, "User declined file transfer");
                        return;
                    }

                    try {
                        IncomingTransfer transfer = openIncomingTransfer(
                                transferId, fileName, fileSize, expectedSha256);
                        incomingTransfers.put(transferId, transfer);
                        sendJson(Map.of(
                                "type", "FILE_TRANSFER_ACCEPT",
                                "transferId", transferId.toString()));
                        System.out.println("Accepted incoming file: " + fileName);
                    } catch (Exception e) {
                        System.err.println("Could not prepare destination file: " + e.getMessage());
                        rejectTransfer(transferId, "Failed to create local file");
                    }
                });
    }

    public IncomingTransfer openIncomingTransfer(
            UUID transferId,
            String fileName,
            long fileSize,
            String expectedSha256) throws IOException, NoSuchAlgorithmException {

        if (!isValidFileName(fileName)) {
            throw new SecurityException("Unsafe file name rejected: " + fileName);
        }

        Files.createDirectories(destinationDir);
        Path target = destinationDir.resolve(fileName).normalize();
        if (!target.startsWith(destinationDir.normalize())) {
            throw new SecurityException("Path traversal blocked: " + fileName);
        }

        Path tempFile = destinationDir.resolve("." + transferId + ".part").normalize();
        return new IncomingTransfer(transferId, fileName, fileSize, expectedSha256, tempFile, destinationDir);
    }

    private void handleBinaryChunk(ByteBuffer payload) {
        if (payload.remaining() <= 16) {
            return;
        }
        UUID transferId = new UUID(payload.getLong(), payload.getLong());
        IncomingTransfer transfer = incomingTransfers.get(transferId);
        if (transfer == null) {
            return;
        }

        byte[] chunk = new byte[payload.remaining()];
        payload.get(chunk);

        try {
            transfer.writeChunk(chunk);
        } catch (IOException e) {
            System.err.println("Error writing file chunk: " + e.getMessage());
            incomingTransfers.remove(transferId);
            transfer.cleanupFailed();
            sendJson(Map.of("type", "FILE_TRANSFER_CANCEL", "transferId", transferId.toString()));
        }
    }

    private void handleIncomingComplete(JsonNode json) {
        UUID transferId = parseUuid(json.path("transferId").asText());
        if (transferId == null) {
            return;
        }
        IncomingTransfer transfer = incomingTransfers.remove(transferId);
        if (transfer == null) {
            return;
        }

        try {
            Path saved = transfer.finishAndVerify();
            System.out.println("File saved successfully: " + saved.toAbsolutePath());
        } catch (Exception e) {
            System.err.println("File verification failed: " + e.getMessage());
            transfer.cleanupFailed();
        }
    }

    private void handleCancelled(JsonNode json) {
        UUID transferId = parseUuid(json.path("transferId").asText());
        if (transferId == null) {
            return;
        }
        IncomingTransfer incoming = incomingTransfers.remove(transferId);
        if (incoming != null) {
            incoming.cleanupFailed();
            System.out.println("Incoming transfer cancelled: " + transferId);
        }
        OutgoingTransfer outgoing = outgoingTransfers.remove(transferId);
        if (outgoing != null) {
            outgoing.cancelled = true;
            System.out.println("Outgoing transfer cancelled: " + transferId);
        }
    }

    private void handleOutgoingAccepted(JsonNode json) {
        UUID transferId = parseUuid(json.path("transferId").asText());
        OutgoingTransfer outgoing = transferId != null ? outgoingTransfers.get(transferId) : null;
        if (outgoing == null) {
            return;
        }

        sendExecutor.submit(() -> streamOutgoingFile(outgoing));
    }

    private void handleOutgoingRejected(JsonNode json) {
        UUID transferId = parseUuid(json.path("transferId").asText());
        if (transferId != null) {
            outgoingTransfers.remove(transferId);
            System.out.println("File transfer rejected by client: " + json.path("reason").asText());
        }
    }

    private void streamOutgoingFile(OutgoingTransfer outgoing) {
        byte[] buffer = new byte[CHUNK_SIZE_BYTES];
        try (InputStream in = Files.newInputStream(outgoing.file)) {
            int bytesRead;
            while (!outgoing.cancelled && (bytesRead = in.read(buffer)) != -1) {
                WebSocket socket = this.webSocket;
                if (socket == null) {
                    return;
                }
                ByteBuffer frame = ByteBuffer.allocate(16 + bytesRead);
                frame.putLong(outgoing.transferId.getMostSignificantBits());
                frame.putLong(outgoing.transferId.getLeastSignificantBits());
                frame.put(buffer, 0, bytesRead);
                frame.flip();

                socket.sendBinary(frame, true).join();
                Thread.sleep(CHUNK_PACE_MS);
            }

            if (!outgoing.cancelled) {
                sendJson(Map.of(
                        "type", "FILE_TRANSFER_COMPLETE",
                        "transferId", outgoing.transferId.toString(),
                        "sha256", outgoing.sha256));
                System.out.println("Finished sending file: " + outgoing.file.getFileName());
            }
        } catch (Exception e) {
            System.err.println("Error streaming outgoing file: " + e.getMessage());
            sendJson(Map.of("type", "FILE_TRANSFER_CANCEL", "transferId", outgoing.transferId.toString()));
        } finally {
            outgoingTransfers.remove(outgoing.transferId);
        }
    }

    private void rejectTransfer(UUID transferId, String reason) {
        sendJson(Map.of(
                "type", "FILE_TRANSFER_REJECT",
                "transferId", transferId.toString(),
                "reason", reason));
    }

    private void sendJson(Map<String, ?> payload) {
        WebSocket socket = this.webSocket;
        if (socket == null) {
            return;
        }
        try {
            socket.sendText(objectMapper.writeValueAsString(payload), true);
        } catch (Exception e) {
            System.err.println("Failed sending file control message: " + e.getMessage());
        }
    }

    public static boolean isValidFileName(String fileName) {
        if (fileName == null || fileName.isBlank() || fileName.length() > 255) {
            return false;
        }
        if (fileName.indexOf('\0') >= 0
                || fileName.contains("/")
                || fileName.contains("\\")
                || fileName.contains("..")
                || fileName.equals(".")) {
            return false;
        }
        for (int i = 0; i < fileName.length(); i++) {
            if (Character.isISOControl(fileName.charAt(i))) {
                return false;
            }
        }
        return true;
    }

    public static String calculateSha256(Path file) throws IOException, NoSuchAlgorithmException {
        MessageDigest digest = MessageDigest.getInstance("SHA-256");
        byte[] buffer = new byte[CHUNK_SIZE_BYTES];
        try (InputStream in = Files.newInputStream(file)) {
            int read;
            while ((read = in.read(buffer)) != -1) {
                digest.update(buffer, 0, read);
            }
        }
        return HexFormat.of().formatHex(digest.digest());
    }

    private static UUID parseUuid(String raw) {
        try {
            return raw != null && !raw.isBlank() ? UUID.fromString(raw) : null;
        } catch (IllegalArgumentException e) {
            return null;
        }
    }

    private static final class OutgoingTransfer {
        final UUID transferId;
        final Path file;
        final long fileSize;
        final String sha256;
        volatile boolean cancelled = false;

        OutgoingTransfer(UUID transferId, Path file, long fileSize, String sha256) {
            this.transferId = transferId;
            this.file = file;
            this.fileSize = fileSize;
            this.sha256 = sha256;
        }
    }

    public static final class IncomingTransfer {
        private final UUID transferId;
        private final String fileName;
        private final long expectedSize;
        private final String expectedSha256;
        private final Path tempFile;
        private final Path destinationDir;
        private final OutputStream out;
        private final MessageDigest digest;
        private long bytesReceived = 0L;

        IncomingTransfer(
                UUID transferId,
                String fileName,
                long expectedSize,
                String expectedSha256,
                Path tempFile,
                Path destinationDir) throws IOException, NoSuchAlgorithmException {
            this.transferId = transferId;
            this.fileName = fileName;
            this.expectedSize = expectedSize;
            this.expectedSha256 = expectedSha256 != null ? expectedSha256.trim().toLowerCase() : "";
            this.tempFile = tempFile;
            this.destinationDir = destinationDir;
            this.out = Files.newOutputStream(tempFile);
            this.digest = MessageDigest.getInstance("SHA-256");
        }

        public synchronized void writeChunk(byte[] chunk) throws IOException {
            if (bytesReceived + chunk.length > expectedSize) {
                throw new IOException("Received bytes exceed declared file size");
            }
            out.write(chunk);
            digest.update(chunk);
            bytesReceived += chunk.length;
        }

        public synchronized Path finishAndVerify() throws IOException {
            out.close();
            if (bytesReceived != expectedSize) {
                throw new IOException("Incomplete file: received " + bytesReceived + " of " + expectedSize);
            }
            String actualHash = HexFormat.of().formatHex(digest.digest());
            if (!expectedSha256.isBlank() && !expectedSha256.equals(actualHash)) {
                throw new IOException("SHA-256 mismatch: expected " + expectedSha256 + " got " + actualHash);
            }

            Path finalPath = resolveUniquePath(destinationDir, fileName);
            Files.move(tempFile, finalPath, StandardCopyOption.REPLACE_EXISTING);
            return finalPath;
        }

        public synchronized void cleanupFailed() {
            try {
                out.close();
            } catch (IOException ignored) {
            }
            try {
                Files.deleteIfExists(tempFile);
            } catch (IOException ignored) {
            }
        }

        private static Path resolveUniquePath(Path dir, String fileName) {
            Path candidate = dir.resolve(fileName).normalize();
            if (!Files.exists(candidate)) {
                return candidate;
            }
            int dot = fileName.lastIndexOf('.');
            String base = dot > 0 ? fileName.substring(0, dot) : fileName;
            String ext = dot > 0 ? fileName.substring(dot) : "";
            int counter = 1;
            while (Files.exists(candidate)) {
                candidate = dir.resolve(base + " (" + counter++ + ")" + ext).normalize();
            }
            return candidate;
        }
    }
}
