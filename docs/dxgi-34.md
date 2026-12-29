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
2. **Encode**: H.264 via Media Foundation em cadeia — hardware com
   `IMFDXGIDeviceManager` sobre o device da duplicação → hardware
   sem manager (NV12 em memória do sistema) → H.264 software →
   tiles JPEG SIMD atuais. HEVC só como bônus sondado. A tentativa
   que entrega fixa a escolha por sessão; só avança em falha, sem
   oscilar durante a sessão (lição da resolução adaptativa revertida
   em 2026-12-22).
3. **Entrega**: track de vídeo WebRTC quando o H.264 virar o
   caminho; data channels seguem pra input/arquivos e o fallback
   WebSocket permanece.

## Estado atual (branch `spike/dxgi`, consolidação nativa)

Sem flag pra ligar: DXGI + H.264 são sondados na inicialização de
cada sessão e são o caminho padrão. Opt-outs de diagnóstico:
`ORBITA_DXGI=0` (também `false`/`off`) volta pra GDI + tiles JPEG;
`ORBITA_DXGI=0` com `ORBITA_DXGI_ENCODE=1` roda a cadeia de
encoders em modo bench (mede e descarta, tiles entregues).
`ORBITA_WEBRTC=0` segue desligando o WebRTC inteiro — sem track,
o encoder nem é criado, mas a captura DXGI continua valendo pros
tiles.

- **Sondagem no log** a cada sessão: adaptadores, saídas,
  duplicação disponível, encoders H.264/HEVC hardware/software, e
  a linha `[dxgi] caminho nativo (#34)` com o valor das variáveis
  (ausente = padrão ligado) — opt-out, binário antigo e duplicação
  falhando nunca mais geram o mesmo log silencioso em GDI.
- **Captura DXGI preferida** com fallback GDI na mesma volta.
  Tela parada: o `AcquireNextFrame` com timeout devolve "sem
  mudança"; frame só-de-ponteiro é detectado pelos metadados da
  duplicação (`AccumulatedFrames = 0`), sem hash em CPU.
- **Track de vídeo H.264**: cadeia de encoders direta via
  IMFTransform (sem sink writer — as duas versões de bench com
  sink quebraram no notebook, 0x80070002 e 0x80070057; o código
  que mede é o que entrega), entrada NV12 convertida na GPU
  (video processor D3D11, textura direto pro MFT; conversão CPU
  de fallback), saída Annex-B com SPS/PPS, CBR por preset (Baixa
  2,5 / Média 5 / Alta 8 Mbps), sem B-frames, keyframe sob
  demanda (PLI/FIR via interceptor RTCP, reconexão, descarte).
  MFT assíncrono dirigido por créditos: `START_OF_STREAM`,
  `ProcessInput` só após `METransformNeedInput` e `ProcessOutput`
  só após `METransformHaveOutput`. O client oferece transceiver
  recvonly com preferência H.264 e mostra `<video>` sob o canvas
  (canvas transparente por cima segue como superfície de
  input/zoom). Encoder ou track falhando em qualquer ponto:
  próxima tentativa da cadeia ou tiles JPEG, sem derrubar a
  sessão nem pedir PIN; client antigo sem m-line de vídeo nem
  recebe a track.
- **Sem cópia CPU com a track entregando**: depois que o primeiro
  frame H.264 é entregue, a cópia GPU→CPU (staging + Map +
  downscale) e o diff/hash de tiles saem do caminho — o frame
  vive na textura GPU retida e a estática vem dos metadados.
  Heartbeat segue em tela parada. Se a track cair ou o encoder
  falhar, o readback da textura retida recompõe os tiles com
  keyframe **na mesma volta** e a cópia CPU retoma da volta
  seguinte; se a conversão GPU desligar ou a tentativa vigente
  não aceitar textura, o readback materializa o frame pra
  conversão CPU uma vez e a cópia por frame retoma. A linha
  `[fps]` mostra `sem cópia CPU N/s` e `diff 0` nesses trechos.

Métricas comparáveis nos mesmos cenários de sempre (tela parada,
uso normal, vídeo): linha `[fps]` com `via DXGI|GDI|xcap`, caminho
vigente (`H.264 hw`, `H.264 sw` ou `tiles`), alvo de ritmo, ms por
etapa, `hw-enc`/`sw-enc ms/frame` e KB/s; log `[video]` por
segundo com capturas/alimentados/entregues/pulados-estática e ms
de conversão/espera/transform; no client, indicador
`WebRTC · H.264` (ou `tela parada · WebRTC · H.264`) e FPS dos
frames apresentados pelo decoder.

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
O teto é o JPEG: implementada a track H.264 descrita acima.

Primeira validação da track (2026-12-27): o Quick Sync ativou, mas
a primeira saída falhou com `ProcessOutput: 0x8000FFFF`
(`E_UNEXPECTED`) e o fallback segurou nos tiles (~20 fps no
YouTube). Causa encontrada no código: faltava
`MFT_MESSAGE_NOTIFY_START_OF_STREAM` e `ProcessOutput` era chamado
sem esperar `METransformHaveOutput` — exatamente a chamada que o
modelo assíncrono define como `E_UNEXPECTED`. Correção: máquina de
créditos NeedInput/HaveOutput, COM MTA na thread da sessão, device
da duplicação com `VIDEO_SUPPORT` + multithread protection,
`IMFDXGIDeviceManager` quando `MF_SA_D3D11_AWARE=1`, CodecAPI antes
dos tipos, tipos negociados a partir dos disponíveis, amostras
conforme `GetInput/OutputStreamInfo`, e cadeia hardware com
manager → hardware sem manager → software → tiles, com etapa e
HRESULT de cada tentativa no log. Aguardando reteste ao vivo.

Reteste seguinte (2026-12-27): Quick Sync ativou e entregou
(`caminho H.264 hw`), mas imagem borrada, qualidade horrível e FPS
caindo — `hw-enc` 30–61 ms/frame e só 7–226 KB/s contra o alvo.
Causas encontradas no código, todas corrigidas nesta etapa:

1. **`AVEncCommonBufferSize` é em bits**, e o código passava bytes
   de dois frames (~33 mil) = VBV de ~4 KB. Keyframe 1080p saía
   com 14 KB. Agora VBV de 250 ms (`bitrate/4` bits), cenário
   `DisplayRemoting`, teto de QP 36, `QualityVsSpeed` 70 e leitura
   de volta de bitrate/VBV/QP no log.
2. **Espera bloqueante por crédito/saída** (10+12 ms dentro da
   volta) somada à conversão NV12 escalar em duas passadas.
   Agora: crédito sondado antes de converter (sem crédito,
   descarta contado e não converte), conversão em uma passada em
   bandas paralelas, encode sem espera — saída é a do frame
   anterior (pipeline de um frame). Frame aceito confirma os
   hashes; descartado sem crédito não confirma e a próxima
   captura reapresenta a tela mais nova.
3. **Timestamps por índice** presumiam 30 fps contínuos mesmo
   alimentando só com mudança; agora timestamp/duração pelo
   relógio real. Tela assentada após movimento ganha keyframe de
   refinamento (~700 ms) em vez de ficar borrada até os 15 s.
4. Bitrate de preset pra texto em baseline: Baixa 2,5 / Média 5 /
   Alta 8 Mbps (≈1 MB/s, abaixo dos 1,7–3 MB/s do JPEG).
5. Log `[video]` por segundo: alimentados/entregues/descartados
   sem crédito, ms de conversão/espera/transform, Mbps real vs
   alvo e QP médio da amostra (`MFSampleExtension_VideoEncodeQP`).

Client conferido: `<video>` em `object-fit: contain` na mesma
geometria do canvas, sem downscale extra — o borrão era do encode.

Reteste (2026-12-27, `34af962`): qualidade melhorou (keyframe de
109 KB), transform ~4–6 ms/frame, espera 0, bitrate 3–4 Mbps —
mas vídeo a ~15 fps: captura 23–30/s e encoder alimentado só
11–15/s, com descartados-sem-crédito ~0. Causa: volta sem crédito
de entrada só coletava a saída e perdia o frame sem contar
descarte (coletar é o que libera o crédito do próximo), e a
alimentação era gated pelo diff amostrado de tiles. Correção:
track ativa alimenta todo frame novo da duplicação (tela parada
pula contado, com manutenção de 1/s e refinamento ao assentar),
drenagem em laço coletar → reler créditos → alimentar o mesmo
frame → coletar, saídas separadas por frame (sem access units
coladas num sample só) e conversão NV12 por iteradores em chunks
sem clamp. Log `[video]` ganhou capturas/s e pulados-estática.
Conversão na GPU (video processor D3D11) fica pra próxima rodada
se a conversão em CPU continuar acima de ~5 ms/frame após isto:
o gargalo medido era alimentação, não conversão.

Reteste (2026-12-27, `a40a61d`): alimentação corrigida — vídeo
alimentados/entregues 23–26/s nos bons momentos, 6–7 Mbps — mas
caindo pra ~15–20 quando a **conversão NV12 em CPU disparava pra
17–71 ms/frame** sob carga (agent+servidor+client+YouTube no mesmo
notebook), com transform a ~6 ms e espera 0. Conversão movida pra
GPU nesta etapa: a captura copia cada frame GPU→GPU pra textura
BGRA própria, o video processor D3D11 converte/escala pra NV12
(BT.601 faixa limitada, mesma cor da conversão CPU, pool de 4
texturas em rodízio pro MFT assíncrono nunca ler textura sendo
reescrita) e a textura vai direto pro MFT como superfície DXGI
(`MFCreateDXGISurfaceBuffer`), sem voltar pra CPU — só na tentativa
com device manager, única que aceita superfície. Qualquer falha
(criação do conversor, blit, superfície recusada no ProcessInput)
desliga a conversão GPU pelo resto da sessão com o motivo no log e
o mesmo frame segue pela conversão CPU, sem aposentar o encoder;
a cadeia de tentativas e o fallback tiles seguem intactos. Log
`[video]` rotula `conversão GPU|CPU|GPU+CPU`. Tela parada a 1–2 fps
é desenho (pulados-estática 28–29, manutenção de 1/s, resposta ao
primeiro movimento na mesma volta da captura): o client agora
mostra "tela parada · WebRTC · H.264" nesse estado — heartbeat de
tiles prova a captura viva — em vez de um FPS baixo com cara de
travamento, sem inventar número.

Reteste (2026-12-28, `890068e`): conversão GPU a **0,1–0,4
ms/frame**, alimentados/entregues **27–30/s** nos bons trechos,
client decodificando ~28 fps com só 4 frames perdidos na sessão
inteira e RTT de 1–4 ms — melhorou de fato, mas ainda não
sustentava 30: a **captura bruta subia pra 13–27 ms sob carga**
porque a cópia GPU→CPU e o diff de tiles continuavam rodando todo
frame mesmo com a track entregando, disputando CPU com
servidor+client+YouTube no mesmo notebook. Correção nesta etapa
(consolidação nativa, acima): com a track ativa e entregando,
cópia CPU e diff saem do caminho, estática vem dos metadados da
duplicação e o fallback pros tiles é readback + keyframe na mesma
volta. Esperado no reteste: `bruta` caindo pra poucos ms, `diff
0`, `sem cópia CPU ~30/s` e capturas sustentadas perto de 30
mesmo sob carga.

Reteste da consolidação nativa (2026-12-28): bruta **0–1 ms**,
`sem cópia CPU 30/s`, regime estável **27–30 entregues/s** — mas
média ~20 fps, porque sob carga o **transform mergulhava pra
50–170 ms/frame** (GPU integrada disputando decode do YouTube +
encode Quick Sync + decode do client) e, com o encode dentro da
volta de captura, as capturas caíam pra **3–9/s** nesses trechos.
Correção: o encoder roda em **thread própria com caixa de correio
de 1 frame (latest-frame-wins)** — a captura deposita o frame mais
novo e segue; frame substituído na caixa é descartado e contado
(`descartados-atraso-encoder` no log `[video]`). Pool de 4
texturas BGRA retidas pra captura não sobrescrever o frame em
encode. Protocolo de créditos e fallback pra tiles intactos; sem
resolução adaptativa nem pacing por deadline. Esperado: capturas
sustentadas perto de 30 mesmo nos mergulhos, com os descartes
aparecendo no contador em vez de segurar a captura.

## O que falta validar antes do PR

1. Reteste ao vivo da consolidação nativa **sem nenhuma variável
   de ambiente**: log `[dxgi] caminho nativo` com
   `ORBITA_DXGI=ausente (padrão ligado)`, track H.264 entregando,
   `sem cópia CPU ~30/s`, `diff 0`, bruta em poucos ms e capturas
   perto de 30 sob carga (YouTube + servidor + client juntos).
2. Queda do vídeo no meio da sessão (fechar o client/derrubar a
   rede): tiles recompõem com keyframe sem novo PIN, e a cópia
   CPU retoma — sem tela travada além de uma volta.
3. Opt-outs: `ORBITA_DXGI=0` volta pra GDI + tiles a 20/s;
   `ORBITA_DXGI=0` + `ORBITA_DXGI_ENCODE=1` roda o bench;
   `ORBITA_WEBRTC=0` segue WebSocket com captura DXGI pros tiles.
4. Client antigo sem m-line de vídeo e hardware sem encoder
   (cadeia até tiles) seguem sem regressão — só o notebook dele
   prova o Quick Sync; os fallbacks são defensivos por desenho.
5. Cursor: o Desktop Duplication não desenha o cursor no frame —
   tratar via metadados de ponteiro ou cursor local no client
   (#36). Não bloqueia o PR do caminho nativo.

## Fora de escopo

- Modo game futuro (otimizar o PC pro jogo + biblioteca de jogos).
- TURN (deploy do servidor), clipboard, agents mobile.
