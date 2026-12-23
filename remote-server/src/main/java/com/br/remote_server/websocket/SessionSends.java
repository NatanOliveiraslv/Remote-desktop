package com.br.remote_server.websocket;

import java.io.IOException;
import java.util.Collections;
import java.util.Map;
import java.util.WeakHashMap;

import org.springframework.web.socket.CloseStatus;
import org.springframework.web.socket.WebSocketMessage;
import org.springframework.web.socket.WebSocketSession;
import org.springframework.web.socket.handler.ConcurrentWebSocketSessionDecorator;

/**
 * Envio serializado por sessão WebSocket.
 *
 * A sessão do Tomcat (StandardWebSocketSession) NÃO aceita envios
 * concorrentes: se uma thread está no meio de um envio binário
 * parcial (relay de frame de tela ou chunk de arquivo) e outra
 * tenta mandar um texto (PONG, JSON de controle, confirmação de
 * arquivo), o Tomcat lança IllegalStateException "The remote
 * endpoint was in state [BINARY_PARTIAL_WRITING]" e a conexão cai
 * (close 1006). Era exatamente o erro ao enviar arquivo do celular:
 * frames/chunks de um lado, resposta JSON do outro, mesma sessão.
 *
 * Correção: todo envio do servidor passa por aqui e é despachado
 * por um ConcurrentWebSocketSessionDecorator único por sessão, que
 * serializa texto e binário numa fila limitada — a thread do relay
 * não bloqueia esperando o cliente lento, e a fila tem teto de
 * tempo/tamanho (estourar encerra a sessão em vez de acumular
 * memória sem limite). O decorator é cacheado pela sessão crua
 * (WeakHashMap: some junto com a sessão), então handlers, relay de
 * arquivos e registros sempre falam com o mesmo decorator daquela
 * conexão, mesmo recebendo a sessão crua nos callbacks.
 */
public final class SessionSends {

    // Um envio individual pode levar até isto antes de a sessão ser
    // considerada travada (cliente lento/morto).
    private static final int SEND_TIME_LIMIT_MS = 10_000;
    // Teto da fila por sessão. Maior que a maior mensagem legítima
    // (frame de tiles / chunk de arquivo de 256 KB) com folga, mas
    // finito: cliente que não drena não acumula memória no servidor.
    private static final int BUFFER_SIZE_LIMIT_BYTES = 8 * 1024 * 1024;

    private static final Map<WebSocketSession, WebSocketSession> DECORATED =
            Collections.synchronizedMap(new WeakHashMap<>());

    private SessionSends() {
    }

    /** Decorator serializador único desta sessão (cria na 1ª vez). */
    public static WebSocketSession wrap(WebSocketSession session) {
        if (session instanceof ConcurrentWebSocketSessionDecorator) {
            return session;
        }
        synchronized (DECORATED) {
            return DECORATED.computeIfAbsent(session,
                    s -> new ConcurrentWebSocketSessionDecorator(
                            s, SEND_TIME_LIMIT_MS, BUFFER_SIZE_LIMIT_BYTES));
        }
    }

    /** Envia texto ou binário serializado com os demais envios da sessão. */
    public static void send(WebSocketSession session, WebSocketMessage<?> message) throws IOException {
        wrap(session).sendMessage(message);
    }

    /** Fecha pelo decorator, serializado com envios em andamento. */
    public static void close(WebSocketSession session, CloseStatus status) throws IOException {
        wrap(session).close(status);
    }
}
