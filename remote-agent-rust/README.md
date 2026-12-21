# Agent em Rust

Migração do agent (issue #30), na ordem decidida: Rust → WebRTC (#23) →
modo game (#34). O agent Java continua oficial até a paridade (Fase 2)
ser validada.

## Estado (2026-12-19)

- **Fase 0 — spike validado** (2026-12-18): login, cadastro, WebSocket
  online no client atual e captura 1920x1080 (~16 FPS com biblioteca
  genérica; modo game pedirá DXGI direto na GPU + encoder por hardware).
- **Fase 1 — núcleo pronto**: `agent-core` com protocolo, configuração,
  consentimento/PIN, cliente HTTP/WebSocket e testes (23).
- **Fase 2 — paridade Windows em andamento**: UI Tauri aprovada como
  oficial, com uma janela por tela no layout aprovado (login, criar
  conta, cadastrar computador, janela principal, configurações, pedido
  de acesso e barra de sessão no canto superior direito). Sessão
  funcionando: consentimento (com PIN para acesso sem aprovação),
  transmissão em tiles com diff (só os tiles que mudaram), mouse e
  teclado injetados, incluindo clique por toque vindo do celular.
  **Falta para a paridade**: transferência de arquivos com progresso e
  credenciais criptografadas em repouso.

## Estrutura

- `agent-core/` — núcleo compartilhado, sem dependência de plataforma:
  protocolo com o servidor (idêntico ao Java), configuração
  (`agent.properties`), consentimento/PIN, transferência de arquivos
  (remontagem de frames, SHA-256, nome seguro), credenciais e cliente
  HTTP/WebSocket com reconexão automática. Traits
  `ScreenCapture`/`InputInjector` definem o que cada plataforma
  implementa (iOS não implementa input — limite da Apple, só
  visualização).
- `agent-desktop/` — aplicativo desktop Tauri (UI em HTML/CSS, uma
  janela por tela em `ui/`), captura e input no Windows.
- `spike/` — prova de conceito da Fase 0.

## Como rodar (Windows)

Pré-requisitos: Rust (rustup, toolchain MSVC) e as ferramentas de
build C++ do Visual Studio. O servidor precisa estar rodando
(localhost, como no agent Java).

```powershell
cd remote-agent-rust
cargo run --release -p agent-desktop
```

Use `--release`: o modo debug roda bem mais devagar e a transmissão
fica lenta. A primeira compilação demora (baixa e compila as
dependências); depois é incremental. O executável final não precisa
do Rust instalado para rodar.

## Testes

```powershell
cargo test -p agent-core
```
