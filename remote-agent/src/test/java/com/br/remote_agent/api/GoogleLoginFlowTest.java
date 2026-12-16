package com.br.remote_agent.api;

import org.junit.jupiter.api.Test;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;

class GoogleLoginFlowTest {

    @Test
    void queryParamExtractsAccessToken() {
        assertEquals("abc123", GoogleLoginFlow.queryParam("accessToken=abc123", "accessToken"));
        assertEquals("abc123", GoogleLoginFlow.queryParam("foo=1&accessToken=abc123&bar=2", "accessToken"));
        assertEquals("a b", GoogleLoginFlow.queryParam("accessToken=a+b", "accessToken"));
    }

    @Test
    void queryParamReturnsNullWhenAbsent() {
        assertNull(GoogleLoginFlow.queryParam("foo=1", "accessToken"));
        assertNull(GoogleLoginFlow.queryParam("", "accessToken"));
        assertNull(GoogleLoginFlow.queryParam(null, "accessToken"));
    }
}
