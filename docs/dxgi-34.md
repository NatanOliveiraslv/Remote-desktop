# DXGI + encode de hardware — caminho nativo (#34)

## Direção (decisão do Natan, 2026-12-26)

Captura DXGI (Desktop Duplication) e encode de hardware são o
**caminho nativo e sempre ativo** do agent — não um "modo game" que
melhora a conexão. A ideia futura de modo game é outra feature:
quando o client ativar, o agent otimiza o PC só pro jogo e mostra
uma interface com os jogos disponíveis no PC. Fora deste spike.

Desenho alvo, com fallback em cadeia sondado na inicialização:

1. **Captura**: DXGI Desktop Duplication → GDI (StretchBlt) → xcap.
   Access lost (UAC, lock, troca de resolução) volta ao GDI na mesma
   volta e tenta recriar a duplicação periodicamente, sem derrubar a
   sessão.
2. **Encode**: H.264 de hardware via Media Foundation (HEVC só como
   bônus sondado) → tiles JPEG SIMD atuais. A sondagem mede se o
   encoder bate o deadline de frame e fixa a escolha por sessão —
   decisão tomada uma vez, sem oscilar durante a sessão (lição da
   resolução adaptativa revertida em 2026-12-22).
3. **Entrega**: track de vídeo WebRTC quando o H.264 virar o
   caminho; data channels seguem pra input/arquivos e o fallback
   WebSocket permanece.

## Spike atual (branch `spike/dxgi`)

Atrás de flags, só pra medir no notebook dele sem quebrar o caminho
atual:

- `ORBITA_DXGI=1` — sondagem completa no log (adaptadores, saídas,
  duplicação disponível, encoders H.264/HEVC hardware/software) e
  captura DXGI preferida com fallback GDI. Tela parada: o
  `AcquireNextFrame` com timeout devolve "sem mudança" e o frame
  anterior é reaproveitado (custo ~0, heartbeat segue).
- `ORBITA_DXGI_ENCODE=1` — bench de encode H.264 via Media
  Foundation (sink writer com transforms de hardware, entrada NV12
  convertida em CPU, saída descartada): mede ms/frame e KB/s no log
  `[fps]` (`hw-enc ... | hw ... KB/s`). Os tiles JPEG continuam
  sendo o que o client recebe; o bench soma custo de CPU, então o
  FPS da sessão com o bench ligado não é o FPS final.

Métricas comparáveis nos mesmos cenários de sempre (tela parada,
uso normal, vídeo): linha `[fps]` com `via DXGI|GDI|xcap`, ms por
etapa e, com o bench, o custo do encode de hardware.

## O que falta pra virar padrão

1. Números do notebook dele (sondagem + logs) decidindo:
   - duplicação abre? captura bruta cai dos 25–42 ms do GDI?
   - existe encoder H.264 de hardware? ms/frame e bitrate viáveis?
2. Se sim: track de vídeo WebRTC no client (decode H.264 do
   navegador), conversão BGRA→NV12 na GPU (a textura já nasce lá),
   keyframe sob pedido (PLI), bitrate por preset.
3. Remover as flags: DXGI/encode de hardware como padrão sondado,
   GDI+JPEG como fallback automático.
4. Cursor: o Desktop Duplication não desenha o cursor no frame —
   tratar via metadados de ponteiro ou cursor local no client (#36).

## Fora de escopo

- Modo game futuro (otimizar o PC pro jogo + biblioteca de jogos).
- TURN (deploy do servidor), clipboard, agents mobile.
