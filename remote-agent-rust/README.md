# Órbita — agent em Rust

Migração do agent (issue #30), na ordem decidida: Rust → WebRTC (#23) →
modo game (#34). O agent Java continua oficial até a paridade (Fase 2)
ser validada.

## Estado (2026-12-21)

- **Órbita + bandeja/instalador (issue #18)**: o agent se chama
  **Órbita** (ícone Portal em órbita, telas claro/dark na identidade
  aprovada), fica na **bandeja do sistema** (fechar a janela principal
  minimiza pra bandeja; menu com abrir, configurações, pausar/retomar
  acesso e sair; status online/offline no tooltip), **inicia com o
  Windows** se o toggle das Configurações estiver ligado (abre só na
  bandeja) e tem **instalador NSIS** (abaixo).
- **Paridade validada e mergeada** (PR #35, issue #30 fechada):
  transferência de arquivos com progresso/SHA-256 e reconexão com
  recuperação de sessão validadas ao vivo. Falta das fases seguintes:
  credenciais criptografadas em repouso e auto-update (#27).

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

## Instalador (Windows)

O instalador é gerado pelo Tauri (NSIS, instalação por usuário, sem
pedir administrador). Pré-requisito além dos de rodar: a CLI do Tauri.

```powershell
cargo install tauri-cli --version "^2"
cd remote-agent-rust\agent-desktop
cargo tauri build
```

O instalador sai em
`remote-agent-rust\target\release\bundle\nsis\Órbita_1.0.0_x64-setup.exe`.
Ele instala o `Órbita.exe` na pasta do usuário, cria atalho no menu
Iniciar e o desinstalador (Configurações → Aplicativos → Órbita).
Os dados (configurações e cadastro do computador) ficam fora da pasta
do programa, na pasta de dados do aplicativo do usuário
(`%APPDATA%\com.br.remote-agent`), então atualizar ou desinstalar não
apaga o cadastro. O instalador ainda não é assinado: o Windows pode
mostrar o aviso do SmartScreen ("Mais informações" → "Executar assim
mesmo").
