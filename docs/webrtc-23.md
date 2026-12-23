# WebRTC (#23) — desenho e spike

- **Status:** desenho aprovado pelo Natan em 2026-12-22; spike na branch `spike/webrtc` (a partir da `main` em `dcea562`).
- **Objetivo:** tirar mídia e input do relay WebSocket e levá-los para uma conexão P2P WebRTC entre o agent e o client, mantendo o servidor Java como dono de contas, PIN/aprovação, ticket e sessão — e o caminho WebSocket atual como fallback automático.
- **Não-objetivo desta etapa:** trocar o codec (continua tile JPEG), subir TURN, mover arquivos/clipboard para o data channel ou remover o relay. Isso é das etapas seguintes (seção 10).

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
                     data channels: tiles · input
                     (depois: arquivos · clipboard)
```

Regras do desenho:

1. **O servidor continua dono da sessão.** Contas, PIN/aprovação, ticket de uso único e o ciclo de vida da sessão não mudam. WebRTC não é um caminho de entrada: ele só existe dentro de uma sessão já autorizada e ativa.
2. **O servidor só repassa sinalização** (offer/answer/ICE) dessa sessão, amarrada ao `remoteSessionId` e conferindo o remetente: de um lado o client dono da sessão, do outro o agent da sessão. Sinal de sessão inexistente, encerrada, não autorizada ou de remetente errado é descartado.
3. **Mídia e input vão P2P** pelos data channels. O servidor não vê tiles nem teclas no caminho feliz.
4. **WebSocket é o fallback automático.** Se o ICE não conectar num timeout curto (no spike: 10s), a sessão segue pelo WebSocket atual, **sem pedir PIN de novo** e sem o usuário fazer nada. O mesmo vale se o data channel cair no meio: tiles/input voltam ao WebSocket (com keyframe forçado na troca de transporte).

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

## 4. Spike — etapa 1 (esta branch)

O spike roda **atrás de flag dos dois lados**; com as flags desligadas, o comportamento é 100% o atual.

| Lado | Como ligar |
|---|---|
| Agent | Variável de ambiente `ORBITA_WEBRTC_SPIKE=1` |
| Client | Query `?webrtc=1` ou `localStorage` com `orbita-webrtc-spike=1` |

Com as flags ligadas, o client cria um `RTCPeerConnection` e três data channels:

| Canal | Configuração | Uso no spike |
|---|---|---|
| `tiles` | Ordenado/confiável | Tiles JPEG atuais (mesmo formato, header de 16B) quando o canal está aberto; senão, WebSocket. Keyframe forçado na abertura do canal |
| `input` | Ordenado/confiável | Input em JSON, idêntico ao protocolo atual, quando o canal está aberto; senão, WebSocket |
| `files` | Confiável | Só abre e loga. A transferência de arquivos **continua no WebSocket** nesta etapa |

Detalhes:

- **ICE:** apenas STUN público (`stun:stun.l.google.com:19302`). Sem TURN no spike — rede que exige relay cai no fallback WebSocket, e isso é um resultado válido do teste, não um bug.
- **Timeout de conexão:** 10s. Se o ICE/data channel não abrir nesse prazo, o `RTCPeerConnection` é descartado e a sessão continua no WebSocket, sem novo PIN.
- **Troca de transporte:** tile e input escolhem o transporte na hora do envio (data channel aberto → P2P; fechado → WebSocket). Ao abrir o canal `tiles`, o agent força um keyframe para o client não ficar com a tela parcial.
- **Indicador na UI:** o client mostra o transporte em uso (WS/WebRTC), para o teste ao vivo não depender de adivinhação.

### Métricas do spike

| Onde | O que registrar |
|---|---|
| Agent | Log `[webrtc]`: estados da conexão ICE/peer, abertura dos canais, frames e bytes enviados pelo data channel |
| Client | Console `[webrtc]` com os mesmos eventos + `getStats()` a cada 5s: candidate pair selecionado, RTT e bytes |

SDP e candidatos completos **não** vão para log (contêm IPs — seção 6). Loga-se tipo/estado/contagem, não o payload.

## 5. Escolha da crate

- **`webrtc` (webrtc-rs) fixada em `=0.21.0`**, isolada num módulo próprio do agent-desktop (`webrtc_spike.rs`), para poder trocar a implementação sem espalhar a dependência pelo agent.
- **`str0m` descartado por ora:** o foco dele é SFU e ele exige loop de rede manual — custo que não se justifica para um spike P2P 1:1. Fica como alternativa se o webrtc-rs virar problema.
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
| NAT simétrico sem TURN | ICE não conecta em algumas redes | Fallback WebSocket no spike; TURN próprio na etapa 3 |
| UDP bloqueado (rede corporativa, firewall) | Idem: sem P2P | Fallback WebSocket; TURN sobre TLS/443 como opção na etapa 3 |
| Crate pré-1.0 (`webrtc` 0.21) | Minor pode quebrar API | Pin exato `=0.21.0` + `Cargo.lock`; módulo isolado `webrtc_spike.rs` |
| SCTP ordenado/confiável | Perda de pacote gera head-of-line blocking: tiles novos esperam retransmissão de tile velho | Avaliar `maxRetransmits`/`maxPacketLifeTime` no canal `tiles` com keyframe de recuperação (pós-spike, com dados de perda real) |
| Relógios diferentes entre máquinas | Latência medida por timestamp agent→client sai errada | Não subtrair relógios de máquinas distintas; usar RTT do `getStats()` e percepção no teste comparativo |
| Notebook fraco (agent) | Encode JPEG + SCTP competem por CPU | Medir no teste comparativo; H.264 por hardware na etapa 2 alivia o encode |
| mDNS/host candidates em LAN | Navegador pode mascarar IP local via mDNS; agent precisa resolver para conectar na mesma rede | Verificar no spike em LAN; se falhar, cai no fallback e vira item da etapa 3 |
| Navegador mobile suspendendo | Aba suspensa derruba ICE/data channel | Graça de 90s já existe; ICE restart na reconexão na etapa 3; no spike, volta ao WebSocket |

## 8. Etapas seguintes

| Etapa | Escopo |
|---|---|
| **1 — Spike (esta branch)** | Data channels `tiles`/`input` com JPEG atual, STUN público, fallback WebSocket, métricas. Atrás de flag |
| **2 — H.264** | Trocar tile JPEG por vídeo H.264. Software só como medição; o definitivo é encode por hardware via Media Foundation + captura DXGI da #34, com sondagem de encoder e fallback quando não houver hardware |
| **3 — TURN e reconexão** | TURN próprio (coturn) com credenciais temporárias emitidas pelo servidor — nunca credencial fixa no client. ICE restart na reconexão mobile reaproveitando a graça de 90s. Arquivos e clipboard no data channel, mantendo consentimento + SHA-256 |
| **4 — Remoção do relay** | Tirar o relay de mídia do servidor (WebSocket fica para controle/sinalização) e modos de stream por intenção (ex.: uso normal vs. modo game #34) |

A ordem importa: H.264 por hardware depende da captura DXGI da #34, e remover o relay só faz sentido depois que TURN + ICE restart cobrirem as redes onde o P2P puro falha.

## 9. Critérios de aceite

### Spike (etapa 1)

- [ ] Com as flags desligadas, nada muda: sessão, tiles, input, arquivos e reconexão idênticos ao atual.
- [ ] Com as flags ligadas e rede favorável, o data channel abre, o indicador mostra WebRTC e tiles/input passam pelo P2P (confirmado nos logs `[webrtc]` dos dois lados).
- [ ] Keyframe forçado na abertura do canal: a tela aparece completa sem esperar diff.
- [ ] ICE falhando (ex.: UDP bloqueado), em até 10s a sessão segue no WebSocket, sem pedir PIN de novo e sem travar a tela.
- [ ] Arquivos continuam transferindo pelo WebSocket com consentimento + SHA-256, com o spike ligado.
- [ ] Sinalização de sessão não autorizada/encerrada ou de remetente errado é descartada pelo servidor.
- [ ] Nenhum log (agent, client, servidor) contém SDP ou candidatos completos.
- [ ] Teste comparativo da seção 10 executado e registrado.

### Etapas seguintes (resumo)

- **Etapa 2:** H.264 por hardware quando disponível (sondagem com fallback), FPS/latência iguais ou melhores que o tile JPEG no mesmo cenário, CPU do agent menor que no encode JPEG.
- **Etapa 3:** sessão conecta via TURN em rede com NAT simétrico/UDP bloqueado; credencial TURN é temporária e emitida pelo servidor; reconexão mobile com ICE restart dentro da graça de 90s sem novo PIN; arquivos/clipboard no data channel com consentimento + SHA-256 mantidos.
- **Etapa 4:** relay de mídia removido sem regressão nas redes testadas; WebSocket restrito a controle/sinalização.

## 10. Plano de teste comparativo WS × WebRTC

Mesmo cenário, mesmo preset, mesma rede, duas rodadas: uma só WebSocket (flags desligadas) e uma com o spike ligado. Coletar nas duas: log `[fps]` do agent, log `[webrtc]` do agent, console `[webrtc]` + `getStats()` do client.

| Cenário | O que fazer | O que observar |
|---|---|---|
| Tela parada | Deixar a tela estática por ~30s | Heartbeat, bytes trafegados, FPS reportado (tela estática não é queda de FPS) |
| Digitar/rolar | Digitar texto e rolar uma página longa | Latência percebida do input, fluidez da rolagem, RTT do `getStats()`, frames/bytes no `[webrtc]` |
| Vídeo | Reproduzir um vídeo em tela cheia por ~1 min | FPS sustentado, bytes/s, CPU do agent, travamentos por head-of-line blocking |

Registrar junto: tipo do candidate pair selecionado (host/srflx — relay não existe no spike), preset usado e rede (LAN ou internet). Latência não se mede subtraindo relógio do agent do relógio do client (seção 7): vale o RTT do `getStats()` e a percepção lado a lado.

## 11. Rollback

Desligar as flags (`ORBITA_WEBRTC_SPIKE` no agent; `?webrtc=1`/`localStorage` no client) volta **100% ao caminho atual**: nenhum tile, input ou arquivo depende do WebRTC nesta etapa, e a sinalização extra simplesmente não é gerada. Não há migração de dados nem mudança de protocolo no caminho WebSocket para desfazer.

## 12. O que o spike prova — e o que não prova

**Prova:**

- que agent (webrtc-rs) e client (navegador) fecham P2P com data channels nas redes testadas, e com qual candidate pair;
- que tiles JPEG e input atuais funcionam sobre data channel sem mudar o formato;
- o ganho (ou não) de latência/FPS contra o relay, no mesmo cenário;
- que o fallback para WebSocket é automático e invisível para o usuário.

**Não prova:**

- comportamento em NAT simétrico/UDP bloqueado (sem TURN, essas redes caem no fallback — cobertura é da etapa 3);
- desempenho de H.264 ou de captura DXGI (etapa 2/#34);
- arquivos/clipboard no data channel (etapa 3);
- estabilidade de longa duração, reconexão mobile com ICE restart, nem escala no servidor (o relay continua existindo);
- que SCTP ordenado/confiável é a configuração final do canal `tiles` — isso se decide com dados de perda do teste comparativo.

## 13. Referências

- **tailremote** — apenas como ideia de arquitetura (P2P com sinalização no servidor). É AGPL: **nenhum código** foi ou será copiado dele.
- **webrtc-rs** — documentação e repositório da crate `webrtc` (versão fixada `=0.21.0`).
- **str0m** — alternativa avaliada e descartada por ora (foco em SFU, loop de rede manual).
