# WebRTC (#23) — desenho e consolidação

- **Status:** desenho aprovado pelo Natan em 2026-12-22; spike validado ao vivo por ele em 2026-12-23 ("ficou bem melhor") e consolidado na branch `spike/webrtc` no mesmo dia, aguardando validação final antes do merge.
- **Objetivo:** tirar mídia, input e arquivos do relay WebSocket e levá-los para uma conexão P2P WebRTC entre o agent e o client, mantendo o servidor Java como dono de contas, PIN/aprovação, ticket e sessão — e o caminho WebSocket atual como fallback automático.
- **Não-objetivo desta etapa:** trocar o codec (continua tile JPEG), subir TURN, clipboard no data channel ou remover o relay. Isso é das etapas seguintes (seção 8).

## 1. Estado atual (ponto de partida)

| Peça | Como é hoje |
|---|---|
| Agent | Rust/Tauri; captura GDI já no tamanho do preset (LOW 960 / MEDIUM 1280 / HIGH 1920), sem resize da tela inteira a cada captura |
| Vídeo | Tiles JPEG de 256px com diff por hash, header de 16B, heartbeat de tela estática; ~15–20 FPS no uso normal |
| Transporte | Tudo via WebSocket, com relay no servidor Java/Spring; envios do servidor serializados por sessão |
| Client | Web React; pinta os tiles em canvas |
| Autorização | PIN/aprovação intactos; ticket WebSocket de uso único (10s); graça de reconexão de 90s |
| Arquivos | Canal WebSocket separado, com consentimento + SHA-256 |

O relay funciona e é o caminho conhecido: qualquer regressão do WebRTC tem para onde voltar sem pedir PIN de novo. O custo dele é latência extra (agent → servidor → client) e banda/CPU do servidor carregando mídia de todas as sessões.

## 2. Arquitetura alvo

```
                 ┌──────────────────────────────┐
                 │  Servidor Java/Spring        │
                 │  contas · PIN/aprovação ·    │
                 │  ticket · sessão · sinalização│
                 └───────▲──────────────▲───────┘
            WebSocket    │              │    WebSocket
        (controle +      │              │    (controle +
         sinalização)    │              │     sinalização)
                 ┌───────┴──────┐ ┌─────┴────────┐
                 │ Agent Rust/  │ │ Client web   │
                 │ Tauri        │ │ React        │
                 └───────┬──────┘ └─────┬────────┘
                         │              │
                         └── WebRTC P2P ┘
                     data channels: tiles · input · files
                     (depois: clipboard)
```

Regras do desenho:

1. **O servidor continua dono da sessão.** Contas, PIN/aprovação, ticket de uso único e o ciclo de vida da sessão não mudam. WebRTC não é um caminho de entrada: ele só existe dentro de uma sessão já autorizada e ativa.
2. **O servidor só repassa sinalização** (offer/answer/ICE) dessa sessão, amarrada ao `remoteSessionId` e conferindo o remetente: de um lado o client dono da sessão, do outro o agent da sessão. Sinal de sessão inexistente, encerrada, não autorizada ou de remetente errado é descartado.
3. **Mídia e input vão P2P** pelos data channels. O servidor não vê tiles nem teclas no caminho feliz.
4. **WebSocket é o fallback automático.** Se o ICE não conectar num timeout curto (10s), o client tenta ICE restart e a sessão segue pelo WebSocket atual, **sem pedir PIN de novo** e sem o usuário fazer nada. O mesmo vale se o data channel cair no meio: tiles/input voltam ao WebSocket (com keyframe forçado na troca de transporte) e arquivos reenviam pelo canal que estiver vivo.

## 3. Sinalização

As mensagens de sinalização trafegam pelos WebSockets que já existem (agent ↔ servidor ↔ client), no formato:

```json
{
  "type": "WEBRTC_SIGNAL",
  "remoteSessionId": "<id da sessão remota ativa>",
  "signal": { "kind": "offer" | "answer" | "ice", "...": "payload SDP/candidato" }
}
```

Validações no servidor antes de repassar:

- a sessão `remoteSessionId` existe, está ativa e já foi autorizada (PIN/aprovação concluídos);
- o remetente é o client dono da sessão ou o agent da sessão — nunca um terceiro;
- `kind` está na lista permitida (`offer`, `answer`, `ice`);
- o tamanho da mensagem respeita um limite definido no servidor (SDP/candidato acima do limite é descartado, não repassado).

## 4. Estado consolidado (esta branch)

O WebRTC é o **caminho padrão** da sessão, sem flags. Opt-out só para diagnóstico:

| Lado | Como desligar |
|---|---|
| Agent | Variável de ambiente `ORBITA_WEBRTC=0` |
| Client | Query `?webrtc=0` ou `localStorage` com `orbita-webrtc=0` |

Com o opt-out num dos lados, o comportamento é 100% o anterior à #23 (WebSocket puro). Sem opt-out, ao aceitar a sessão o client cria um `RTCPeerConnection` e três data channels:

| Canal | Configuração | Uso |
|---|---|---|
| `tiles` | Ordenado/confiável | Tiles JPEG atuais (mesmo formato, header de 16B) quando o canal está aberto; senão, WebSocket. Keyframe forçado na abertura e na retomada do canal |
| `input` | Ordenado/confiável | Input em JSON, idêntico ao protocolo atual, quando o canal está aberto; senão, WebSocket |
| `files` | Ordenado/confiável | Transferência de arquivos nos dois sentidos, mesmo protocolo do canal WebSocket dedicado (JSON de controle + frames binários com header de 16B), quando aberto; senão, o canal WebSocket dedicado |

Arquivos no canal direto:

- **Mesmas garantias:** consentimento no PC, SHA-256 calculado durante o stream e conferido no fim, progresso, cancelamento e confirmação de salvamento — nada muda para o usuário além da velocidade.
- **Transporte por transferência:** a resposta (aceite/recusa/chunks/confirmação) volta pelo mesmo transporte do pedido. Pedido novo prefere o canal direto quando aberto.
- **Chunk de 256 KB em sub-frames de 64 KB** no data channel, mesmo header de 16B; o outro lado só concatena os dados.
- **Fragmentação ≤16 KB em todos os data channels** (tiles, files, input): o teto negociado do SCTP (`a=max-message-size`, lido via `sctp().max_message_size()` e logado) pode ser 64 KB ou menos — keyframe a 1920 e sub-frame de 64 KB + header estouravam com "larger than maximum message size" e derrubavam o canal em loop (teste ao vivo de 2026-12-25). Fragmento: magic `ORBF` + versão + flags (último/texto) + id u32, remontagem no receptor; suporte anunciado com `"frag": true` na offer/answer, mensagem crua de peer antigo continua aceita e, sem anúncio, mensagem acima do teto cai pro WebSocket uma vez (canal marcado quebrado na sessão, sem loop de restart).
- **Queda no meio / idempotência:** o envio pendente do client (memória do módulo + IndexedDB) guarda `transferId` estável e estágio (na fila/pedido/aceito/enviando/confirmando). Se a conexão recarregar depois do pedido — seletor aberto por muito tempo no celular — o mesmo `transferId` é reapresentado e o agent responde o estado atual: consentimento já aberto continua um só (sem segundo aceite na tela), download em andamento retoma de `receivedBytes` e transferência encerrada devolve o desfecho registrado (salvo/recusado/falha/cancelado), sem baixar de novo. Chunks negociados com `chunkOffset` levam a posição no arquivo (header de 24B: UUID + offset), então chunk repetido da retomada é ignorado e lacuna pede retomada do ponto certo. O agent mantém consentimento/download parcial retidos na queda do transporte (expira em 180s sem retomada) em vez de apagar e recomeçar. No client, arquivos não desligam durante a reconexão da sessão e socket mudo após suspensão é provado com PING antes de reconectar, para a conexão não recarregar à toa.
- **Backpressure:** fila curta dos dois lados (agent: 16 mensagens; client: `bufferedAmount`), sem acumular o arquivo na memória.

Reconexão:

- **ICE restart** iniciado pelo client (offer com `restart: true`, mesmo peer e mesmos canais no agent) ao peer cair para `disconnected`/`failed`, ao canal de tiles fechar, ao voltar da suspensão e quando o canal não abre no timeout inicial. Até 3 tentativas por episódio de queda; o contador zera quando o P2P volta.
- **Graça de 90s reaproveitada:** se o WebSocket de sinalização também caiu (suspensão mobile), o restart espera ele voltar; no `CONNECTION_ACCEPTED` da reconexão, peer vivo é mantido, peer caído tenta restart e peer morto é substituído — sem novo PIN em nenhum caso.
- **Fallback durante a queda:** tiles/input voltam ao WebSocket imediatamente (keyframe forçado); a sessão nunca espera o P2P para continuar.

Detalhes:

- **ICE:** apenas STUN público (`stun:stun.l.google.com:19302`). Sem TURN nesta etapa — rede que exige relay cai no fallback WebSocket, e isso é comportamento esperado, não bug. TURN entra na etapa do deploy (seção 8).
- **Timeout de conexão:** 10s para o canal de tiles abrir; estourado, tenta ICE restart e o WebSocket segue carregando.
- **Indicador na UI:** o client mostra o transporte em uso (WS/WebRTC) ao lado do FPS.

### Métricas

| Onde | O que registrar |
|---|---|
| Agent | Log `[webrtc]`: estados da conexão ICE/peer, abertura/fechamento dos canais, frames e bytes pelo canal de tiles a cada 5s |
| Client | Console `[webrtc]` com os mesmos eventos + `getStats()` a cada 5s: candidate pair selecionado, RTT e bytes |

SDP e candidatos completos **não** vão para log (contêm IPs — seção 6). Loga-se tipo/estado/contagem, não o payload.

## 5. Escolha da crate

- **`webrtc` (webrtc-rs) fixada em `=0.21.0`**, isolada num módulo próprio do agent-desktop (`webrtc.rs`), para poder trocar a implementação sem espalhar a dependência pelo agent.
- **`str0m` descartado por ora:** o foco dele é SFU e ele exige loop de rede manual — custo que não se justifica para um P2P 1:1. Fica como alternativa se o webrtc-rs virar problema.
- A crate é **pré-1.0**: minor pode quebrar API. Por isso o pin é exato (`=0.21.0`) e o `Cargo.lock` vai junto — atualizar é uma decisão consciente, com teste, não um efeito colateral de `cargo update`.

## 6. Segurança e privacidade

- **Criptografia:** DTLS-SRTP é nativo do WebRTC; os data channels trafegam sobre DTLS. O P2P não é um canal "por fora" da segurança atual.
- **Sinalização só pós-autorização:** offer/answer/ICE só são repassados para sessão já autorizada e ativa, com remetente conferido (seção 3). Não existe como um terceiro abrir P2P com um agent sem passar por PIN/aprovação.
- **PIN/aprovação intactos:** nada no fluxo de acesso muda; o fallback também não pede PIN de novo porque a sessão já estava autorizada.
- **IPs em SDP/ICE:** SDP e candidatos contêm IPs locais e públicos. Não logar SDP/candidatos completos em nenhum dos lados (agent, client, servidor); métricas registram só estado/tipo/contagem.
- **Limites no servidor:** tamanho máximo de mensagem de sinalização aplicado antes do repasse, para o canal de sinalização não virar vetor de abuso contra a sessão alheia nem contra o próprio servidor.

## 7. Riscos conhecidos

| Risco | Impacto | Mitigação / onde é tratado |
|---|---|---|
| NAT simétrico sem TURN | ICE não conecta em algumas redes | Fallback WebSocket; TURN próprio na etapa do deploy |
| UDP bloqueado (rede corporativa, firewall) | Idem: sem P2P | Fallback WebSocket; TURN sobre TLS/443 como opção na etapa do deploy |
| Crate pré-1.0 (`webrtc` 0.21) | Minor pode quebrar API | Pin exato `=0.21.0` + `Cargo.lock`; módulo isolado `webrtc.rs` |
| SCTP ordenado/confiável | Perda de pacote gera head-of-line blocking: tiles novos esperam retransmissão de tile velho | Avaliar `maxRetransmits`/`maxPacketLifeTime` no canal `tiles` com keyframe de recuperação, com dados de perda real |
| Relógios diferentes entre máquinas | Latência medida por timestamp agent→client sai errada | Não subtrair relógios de máquinas distintas; usar RTT do `getStats()` e percepção no teste comparativo |
| Notebook fraco (agent) | Encode JPEG + SCTP competem por CPU | Medir no teste comparativo; H.264 por hardware na etapa 2 alivia o encode |
| mDNS/host candidates em LAN | Navegador pode mascarar IP local via mDNS; agent precisa resolver para conectar na mesma rede | Validado em LAN no spike; se falhar numa rede, cai no fallback |
| Navegador mobile suspendendo | Aba suspensa derruba ICE/data channel | Graça de 90s + ICE restart na volta; enquanto isso, WebSocket carrega a sessão |

## 8. Etapas seguintes

| Etapa | Escopo |
|---|---|
| **1 — Spike (validado)** | Data channels `tiles`/`input` com JPEG atual, STUN público, fallback WebSocket, métricas. Atrás de flag |
| **2 — Consolidação (esta branch)** | WebRTC padrão sem flags (opt-out de diagnóstico), arquivos no canal `files`, ICE restart com a graça de 90s, limpeza dos nomes de spike |
| **3 — H.264** | Trocar tile JPEG por vídeo H.264. Software só como medição; o definitivo é encode por hardware via Media Foundation + captura DXGI da #34, com sondagem de encoder e fallback quando não houver hardware |
| **4 — TURN no deploy** | TURN próprio (coturn) com credenciais temporárias emitidas pelo servidor — nunca credencial fixa no client. Clipboard no data channel |
| **5 — Remoção do relay** | Tirar o relay de mídia do servidor (WebSocket fica para controle/sinalização) e modos de stream por intenção (ex.: uso normal vs. modo game #34) |

A ordem importa: H.264 por hardware depende da captura DXGI da #34, e remover o relay só faz sentido depois que o TURN cobrir as redes onde o P2P puro falha.

## 9. Critérios de aceite

### Consolidação (esta branch)

- [ ] Sem nenhuma flag, conectar normalmente: indicador vira WebRTC e tiles/input passam pelo P2P (logs `[webrtc]` dos dois lados).
- [ ] Arquivo do celular para o PC e do PC para o celular pelo canal direto, com consentimento, progresso e SHA-256 conferido.
- [ ] Seletor de arquivos aberto por muito tempo no celular: ao escolher, o arquivo envia sozinho (canal direto ou fallback), sem selecionar de novo; consentimento aparece UMA vez no PC e o arquivo baixa uma vez, mesmo se a conexão do celular recarregar no meio.
- [ ] Queda/reconexão (suspensão, troca de rede, Wi-Fi desligado e religado): sessão não cai, sem novo PIN; P2P retoma via ICE restart ou o WebSocket carrega.
- [ ] ICE falhando (ex.: opt-out no agent, `ORBITA_WEBRTC=0`): sessão segue no WebSocket, sem pedir PIN de novo e sem travar a tela.
- [ ] Opt-out no client (`?webrtc=0`): idem, WebSocket puro.
- [ ] Sinalização de sessão não autorizada/encerrada ou de remetente errado é descartada pelo servidor.
- [ ] Nenhum log (agent, client, servidor) contém SDP ou candidatos completos.

### Etapas seguintes (resumo)

- **H.264:** encode por hardware quando disponível (sondagem com fallback), FPS/latência iguais ou melhores que o tile JPEG no mesmo cenário, CPU do agent menor que no encode JPEG.
- **TURN:** sessão conecta via TURN em rede com NAT simétrico/UDP bloqueado; credencial TURN é temporária e emitida pelo servidor; clipboard no data channel.
- **Remoção do relay:** relay de mídia removido sem regressão nas redes testadas; WebSocket restrito a controle/sinalização.

## 10. Plano de teste comparativo WS × WebRTC (spike, já executado)

Mesmo cenário, mesmo preset, mesma rede, duas rodadas: uma só WebSocket (opt-out) e uma com WebRTC. Executado no spike e validado ao vivo pelo Natan em 2026-12-23; mantido aqui como referência para regressões. Coletar nas duas: log `[fps]` do agent, log `[webrtc]` do agent, console `[webrtc]` + `getStats()` do client.

| Cenário | O que fazer | O que observar |
|---|---|---|
| Tela parada | Deixar a tela estática por ~30s | Heartbeat, bytes trafegados, FPS reportado (tela estática não é queda de FPS) |
| Digitar/rolar | Digitar texto e rolar uma página longa | Latência percebida do input, fluidez da rolagem, RTT do `getStats()`, frames/bytes no `[webrtc]` |
| Vídeo | Reproduzir um vídeo em tela cheia por ~1 min | FPS sustentado, bytes/s, CPU do agent, travamentos por head-of-line blocking |

Registrar junto: tipo do candidate pair selecionado (host/srflx — relay ainda não existe), preset usado e rede (LAN ou internet). Latência não se mede subtraindo relógio do agent do relógio do client (seção 7): vale o RTT do `getStats()` e a percepção lado a lado.

## 11. Rollback

Opt-out num dos lados (`ORBITA_WEBRTC=0` no agent; `?webrtc=0`/`localStorage` no client) volta **100% ao caminho WebSocket**: nenhum tile, input ou arquivo depende do WebRTC para funcionar, e a sinalização extra simplesmente não é gerada ou é ignorada. Não há migração de dados nem mudança de protocolo no caminho WebSocket para desfazer.

## 12. O que está provado — e o que não está

**Provado (spike validado ao vivo em 2026-12-23):**

- agent (webrtc-rs) e client (navegador) fecham P2P com data channels nas redes testadas;
- tiles JPEG e input atuais funcionam sobre data channel sem mudar o formato;
- ganho de fluidez contra o relay no uso real do Natan, com encode SIMD das tiles;
- fallback para WebSocket automático e invisível para o usuário.

**Não provado (validação da consolidação e etapas seguintes):**

- arquivos no canal direto e ICE restart na suspensão mobile (esta branch, aguardando validação);
- comportamento em NAT simétrico/UDP bloqueado (sem TURN, essas redes caem no fallback — cobertura é da etapa do deploy);
- desempenho de H.264 ou de captura DXGI (etapa 3/#34);
- estabilidade de longa duração e escala no servidor (o relay continua existindo);
- que SCTP ordenado/confiável é a configuração final do canal `tiles` — isso se decide com dados de perda real.

## 13. Referências

- **tailremote** — apenas como ideia de arquitetura (P2P com sinalização no servidor). É AGPL: **nenhum código** foi ou será copiado dele.
- **webrtc-rs** — documentação e repositório da crate `webrtc` (versão fixada `=0.21.0`).
- **str0m** — alternativa avaliada e descartada por ora (foco em SFU, loop de rede manual).
