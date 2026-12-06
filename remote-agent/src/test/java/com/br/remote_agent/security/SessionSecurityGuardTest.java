package com.br.remote_agent.security;

import org.junit.jupiter.api.Test;

import java.util.Set;

import static org.junit.jupiter.api.Assertions.*;

class SessionSecurityGuardTest {

    @Test
    void testAllowedUsersFilter() {
        SessionSecurityGuard openGuard = new SessionSecurityGuard(Set.of(), false, "");
        assertTrue(openGuard.isUserAllowed("anyone@example.com"));

        SessionSecurityGuard restrictedGuard = new SessionSecurityGuard(
                Set.of("owner@example.com"), false, "");
        assertTrue(restrictedGuard.isUserAllowed("Owner@Example.com"));
        assertFalse(restrictedGuard.isUserAllowed("other@example.com"));
        assertFalse(restrictedGuard.isUserAllowed(""));
    }

    @Test
    void testRateLimitsAfterConsecutiveRejections() {
        SessionSecurityGuard guard = new SessionSecurityGuard(Set.of(), false, "", 60_000L);
        String user = "user@example.com";

        assertFalse(guard.isBlocked(user));
        guard.recordRejection(user);
        guard.recordRejection(user);
        assertFalse(guard.isBlocked(user));

        guard.recordRejection(user); // 3rd rejection triggers block
        assertTrue(guard.isBlocked(user));

        guard.recordAcceptance(user);
        assertFalse(guard.isBlocked(user));
    }

    @Test
    void testUnattendedPinVerificationAndLockout() {
        String pinHash = SessionSecurityGuard.hashPin("123456");
        SessionSecurityGuard guard = new SessionSecurityGuard(Set.of(), true, pinHash, 60_000L);
        String user = "owner@example.com";

        assertTrue(guard.verifyUnattendedPin("123456", user));
        assertFalse(guard.isBlocked(user));

        for (int i = 0; i < SessionSecurityGuard.MAX_FAILED_PIN_ATTEMPTS; i++) {
            assertFalse(guard.verifyUnattendedPin("wrong-pin", user));
        }
        assertTrue(guard.isBlocked(user));
    }
}
