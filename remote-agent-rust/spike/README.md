# Spike Rust do agent (Fase 0 — issue #30)

Prova de conceito descartável da migração do agent para Rust.
Critério de pronto: conectar no servidor atual e aparecer **online** no
client, com um frame de tela capturado.

## O que ele faz

1. Pede e-mail/senha (ou lê `SPIKE_EMAIL` / `SPIKE_PASSWORD`)
2. `POST /auth/sign-in` e `POST /computers/create` (cadastra
   "PC (spike Rust)" na conta — pode remover depois pelo menu do client)
3. Conecta no WebSocket do agent com o mesmo handshake do agent Java
   e envia `AGENT_STATUS`
4. Captura a tela do monitor primário, salva `spike-frame.png` e mede
   quantos FPS a captura sustenta (30 frames)
5. Fica online imprimindo as mensagens do servidor até Ctrl+C

## Como rodar (Windows)

Pré-requisito: Rust instalado via [rustup](https://rustup.rs)
(toolchain MSVC + ferramentas de build do Visual Studio C++) e o
servidor rodando em `localhost:8080`.

```powershell
cd remote-agent-rust\spike
cargo run --release
```

A primeira compilação baixa as dependências e demora alguns minutos;
as seguintes são rápidas. O executável final fica em
`target\release\remote-agent-spike.exe` e roda sem Rust instalado.
