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
- `ORBITA_DXGI=1` também tenta a **track de vídeo H.264**: encoder
  de hardware direto via IMFTransform (sem sink writer — as duas
  versões de bench com sink quebraram no notebook, 0x80070002 e
  0x80070057; o código que mede agora é o que entrega), entrada
  NV12 convertida em CPU, saída Annex-B com SPS/PPS, CBR por
  preset (Baixa 1,5 / Média 2,5 / Alta 4 Mbps), sem B-frames,
  keyframe sob demanda (PLI/FIR via interceptor RTCP, reconexão,
  descarte). O client oferece transceiver recvonly com preferência
  H.264 e mostra `<video>` sob o canvas (canvas transparente por
  cima segue como superfície de input/zoom). Encoder ou track
  falhando em qualquer ponto: tiles JPEG seguem, sem derrubar a
  sessão nem pedir PIN; client antigo sem m-line de vídeo nem
  recebe a track.
- `ORBITA_DXGI_ENCODE=1` sozinho — o mesmo encoder em modo bench
  (mede ms/frame e KB/s no `[fps]`, descarta a saída, tiles
  entregues).

Métricas comparáveis nos mesmos cenários de sempre (tela parada,
uso normal, vídeo): linha `[fps]` com `via DXGI|GDI|xcap`, caminho
vigente (`H.264 hw` ou `tiles`), alvo de ritmo, ms por etapa,
`hw-enc ms/frame` e `hw KB/s`; no client, indicador
`WebRTC · H.264` e FPS dos frames apresentados pelo decoder.

## Medido no notebook (2026-12-27)

Intel HD Graphics 5500, saída 1920×1080, duplicação OK, encoder
H.264 de hardware presente (Intel Quick Sync Video H.264 Encoder
MFT), sem HEVC. Captura DXGI bruta **2–17 ms** contra 35–61 ms do
GDI — mas o teto de ritmo de 50 ms segurava a captura em 14–19/s,
e em vídeo o gargalo migrou pro encode JPEG (23–35 ms, ~20
tiles/frame, até 2,5 MB/s). Ajustes desta etapa: bench consertado
(sink em memória) pra medir o Quick Sync de verdade e alvo de
captura de **30/s só quando a captura é DXGI** (GDI segue 20/s),
sem pacing por deadline nem resolução adaptativa. Se em vídeo o
encode JPEG virar o teto mesmo com captura barata, é o sinal pra
track de vídeo H.264 (etapa seguinte).

Reteste com alvo 30/s (2026-12-27): captura chegou a 30/s parado
(bruta 0–4 ms), mas em vídeo caiu pra 14–27/s — encode JPEG
18–42 ms com ~18 tiles/frame e 1,7–3 MB/s, captura bruta subindo
pra 11–25 ms sob carga (agent+servidor+client no mesmo notebook).
O teto é o JPEG: implementada a track H.264 descrita acima,
aguardando validação ao vivo.

## O que falta pra virar padrão

1. Números do notebook dele (sondagem + logs) decidindo:
   - duplicação abre? captura bruta cai dos 25–42 ms do GDI?
   - existe encoder H.264 de hardware? ms/frame e bitrate viáveis?
2. Track de vídeo H.264 implementada atrás da flag (acima);
   falta validar ao vivo e, se a conversão NV12 em CPU pesar,
   mover BGRA→NV12 pra GPU (a textura já nasce lá).
3. Remover as flags: DXGI/encode de hardware como padrão sondado,
   GDI+JPEG como fallback automático.
4. Cursor: o Desktop Duplication não desenha o cursor no frame —
   tratar via metadados de ponteiro ou cursor local no client (#36).

## Fora de escopo

- Modo game futuro (otimizar o PC pro jogo + biblioteca de jogos).
- TURN (deploy do servidor), clipboard, agents mobile.
