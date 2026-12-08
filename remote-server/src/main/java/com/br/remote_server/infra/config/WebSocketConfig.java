package com.br.remote_server.infra.config;

import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.web.socket.config.annotation.EnableWebSocket;
import org.springframework.web.socket.config.annotation.WebSocketConfigurer;
import org.springframework.web.socket.config.annotation.WebSocketHandlerRegistry;
import org.springframework.web.socket.server.standard.ServletServerContainerFactoryBean;

import com.br.remote_server.infra.websocket.AgentHandshakeInterceptor;
import com.br.remote_server.websocket.handler.AgentFileWebSocketHandler;
import com.br.remote_server.websocket.handler.AgentWebSocketHandler;
import com.br.remote_server.websocket.handler.ClientFileWebSocketHandler;
import com.br.remote_server.websocket.handler.ClientWebSocketHandler;

@Configuration
@EnableWebSocket
public class WebSocketConfig implements WebSocketConfigurer {

    @Autowired
    private AgentWebSocketHandler agentWebSocketHandler;
    @Autowired
    private ClientWebSocketHandler clientWebSocketHandler;
    @Autowired
    private AgentHandshakeInterceptor agentHandshakeInterceptor;
    @Autowired
    private ClientFileWebSocketHandler clientFileWebSocketHandler;
    @Autowired
    private AgentFileWebSocketHandler agentFileWebSocketHandler;

    @Override
    public void registerWebSocketHandlers(WebSocketHandlerRegistry registry) {
        registry.addHandler(agentWebSocketHandler, "/ws/agent").addInterceptors(agentHandshakeInterceptor)
                .setAllowedOrigins("*");
        registry.addHandler(clientWebSocketHandler, "/ws/client").setAllowedOrigins("*");

        // Canal separado para transferência de arquivos
        registry.addHandler(agentFileWebSocketHandler, "/ws/files/agent")
                .addInterceptors(agentHandshakeInterceptor)
                .setAllowedOrigins("*");
        registry.addHandler(clientFileWebSocketHandler, "/ws/files/client")
                .setAllowedOrigins("*");
    }

    @Bean
    public ServletServerContainerFactoryBean createWebSocketContainer() {
        ServletServerContainerFactoryBean container = new ServletServerContainerFactoryBean();
        container.setMaxBinaryMessageBufferSize(4 * 1024 * 1024);
        container.setMaxTextMessageBufferSize(64 * 1024);
        return container;
    }

}
