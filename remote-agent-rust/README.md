# Agent em Rust

Migração do agent (issue #30), na ordem decidida: Rust → WebRTC (#23) →
modo game (#34). O agent Java continua oficial até a paridade (Fase 2).

## Estrutura

- `agent-core/` — núcleo compartilhado, sem dependência de plataforma:
  protocolo com o servidor (idêntico ao Java), configuração
  (`agent.properties`), consentimento/PIN, transferência de arquivos
  (remontagem de frames, SHA-256, nome seguro) e credenciais.
  Traits `ScreenCapture`/`InputInjector` definem o que cada plataforma
  implementa.
- `spike/` — prova de conceito da Fase 0 (validada em 2026-12-18:
  login, cadastro, WebSocket online, captura 1920x1080 a ~16 FPS com
  biblioteca genérica; modo game pedirá DXGI direto + encode hardware).

## Testes

```powershell
cargo test
```
