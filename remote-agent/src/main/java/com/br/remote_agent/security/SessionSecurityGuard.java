package com.br.remote_agent.security;

import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.HexFormat;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;

/**
 * Enforces per-requester authorization, rate-limiting on rejections / failed PINs,
 * and constant-time verification for optional unattended access PINs.
 */
public final class SessionSecurityGuard {

    public static final int MAX_CONSECUTIVE_REJECTIONS = 3;
    public static final int MAX_FAILED_PIN_ATTEMPTS = 5;
    public static final long COOLDOWN_MS = 5 * 60 * 1000L; // 5 minutes

    private final Set<String> allowedUsers;
    private final String unattendedPinHash;
    private final boolean unattendedEnabled;
    private final long cooldownMs;

    private final Map<String, RequesterState> requesterStates = new ConcurrentHashMap<>();

    public SessionSecurityGuard(
            Set<String> allowedUsers,
            boolean unattendedEnabled,
            String unattendedPinHash) {
        this(allowedUsers, unattendedEnabled, unattendedPinHash, COOLDOWN_MS);
    }

    public SessionSecurityGuard(
            Set<String> allowedUsers,
            boolean unattendedEnabled,
            String unattendedPinHash,
            long cooldownMs) {
        this.allowedUsers = allowedUsers != null ? Set.copyOf(allowedUsers) : Set.of();
        this.unattendedEnabled = unattendedEnabled && unattendedPinHash != null && !unattendedPinHash.isBlank();
        this.unattendedPinHash = unattendedPinHash != null ? unattendedPinHash.trim().toLowerCase() : "";
        this.cooldownMs = Math.max(1000L, cooldownMs);
    }

    public boolean isUnattendedEnabled() {
        return unattendedEnabled;
    }

    /**
     * Checks if the requester is authorized. When allowedUsers is empty, any owner
     * authenticated by remote-server is permitted.
     */
    public boolean isUserAllowed(String requestedBy) {
        if (allowedUsers.isEmpty()) {
            return true;
        }
        if (requestedBy == null || requestedBy.isBlank()) {
            return false;
        }
        return allowedUsers.contains(requestedBy.trim().toLowerCase());
    }

    /**
     * Returns true if the requester is currently in cooldown due to repeated rejections
     * or failed PIN attempts.
     */
    public boolean isBlocked(String requestedBy) {
        String key = normalizeKey(requestedBy);
        RequesterState state = requesterStates.get(key);
        if (state == null) {
            return false;
        }
        long now = System.currentTimeMillis();
        if (state.blockedUntilMs > now) {
            return true;
        }
        if (state.blockedUntilMs > 0 && state.blockedUntilMs <= now) {
            // Cooldown expired; reset counters
            requesterStates.remove(key);
        }
        return false;
    }

    public void recordAcceptance(String requestedBy) {
        requesterStates.remove(normalizeKey(requestedBy));
    }

    public void recordRejection(String requestedBy) {
        String key = normalizeKey(requestedBy);
        requesterStates.compute(key, (k, current) -> {
            RequesterState state = current != null ? current : new RequesterState();
            state.consecutiveRejections++;
            if (state.consecutiveRejections >= MAX_CONSECUTIVE_REJECTIONS) {
                state.blockedUntilMs = System.currentTimeMillis() + cooldownMs;
            }
            return state;
        });
    }

    /**
     * Verifies an incoming unattended PIN in constant time.
     * Records a failed attempt on mismatch and triggers lockout after MAX_FAILED_PIN_ATTEMPTS.
     */
    public boolean verifyUnattendedPin(String rawPin, String requestedBy) {
        if (!unattendedEnabled || rawPin == null || rawPin.isBlank()) {
            return false;
        }

        String incomingHash = hashPin(rawPin);
        boolean matches = MessageDigest.isEqual(
                incomingHash.getBytes(StandardCharsets.UTF_8),
                unattendedPinHash.getBytes(StandardCharsets.UTF_8)
        );

        String key = normalizeKey(requestedBy);
        if (matches) {
            requesterStates.remove(key);
            return true;
        }

        requesterStates.compute(key, (k, current) -> {
            RequesterState state = current != null ? current : new RequesterState();
            state.failedPinAttempts++;
            if (state.failedPinAttempts >= MAX_FAILED_PIN_ATTEMPTS) {
                state.blockedUntilMs = System.currentTimeMillis() + cooldownMs;
            }
            return state;
        });
        return false;
    }

    /**
     * Computes the lowercase SHA-256 hex digest of a PIN/password.
     */
    public static String hashPin(String rawPin) {
        try {
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            byte[] hashBytes = digest.digest(rawPin.getBytes(StandardCharsets.UTF_8));
            return HexFormat.of().formatHex(hashBytes);
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException("SHA-256 algorithm not available", e);
        }
    }

    private static String normalizeKey(String requestedBy) {
        if (requestedBy == null || requestedBy.isBlank()) {
            return "anonymous";
        }
        return requestedBy.trim().toLowerCase();
    }

    private static final class RequesterState {
        int consecutiveRejections = 0;
        int failedPinAttempts = 0;
        long blockedUntilMs = 0L;
    }
}
