# Deploy — AWS Ohio (EC2 + coturn) + Cloudflare Pages + Supabase

Arquitetura (projeto de teste, custo coberto pelos créditos, sem
cartão em serviço de relay):

| Peça | Onde | Endereço |
|---|---|---|
| Client (site estático) | Cloudflare Pages | `https://<projeto>.pages.dev` |
| Servidor Java + HTTPS (Caddy) + coturn (relay TURN) | EC2 t3.small, AWS Ohio (us-east-2) | `https://orbita-acesso-remoto.duckdns.org` |
| Banco Postgres | Supabase (continua onde está, Brasil) | connection string do pooler |

O agent (Órbita) aponta pro servidor por configuração interna
(`ORBITA_SERVER_URL`), nunca por tela — nenhuma tela pede ou mostra
servidor, como sempre.

> Por que Ohio e não São Paulo: a conta AWS no plano Free ficou
> restrita à região atribuída (Ohio); São Paulo exigia upgrade pro
> plano pago e ativação dos "recursos avançados" — decisão de
> 2026-12-29 foi não fazer upgrade. Custo disso: sinalização e
> consultas ao Supabase ganham ~100 ms de latência. O vídeo em si
> vai direto entre agent e client (P2P) ou pelo coturn na VM, então
> a tela não fica lenta por causa da região do servidor.

> Por que coturn próprio e não TURN gerenciado: o TURN da
> Cloudflare tem 1.000 GB/mês grátis, mas pede forma de pagamento
> pra ativar o Realtime. Decisão de 2026-12-29: relay na própria
> EC2, sem cartão. O preço é a banda do relay sair da VM (ver
> custos).

> Por que não Oracle: o Free Tier da Oracle no Brasil passou a ser
> só para pessoa jurídica (exige CNPJ) — constatado no cadastro em
> 2026-12-28, onde o "Customer type" só oferecia Corporate.

> RLS do Supabase: ativo em todas as tabelas (confirmado em
> 2026-12-29). Antes de expor, vale uma conferida rápida em
> **Advisors → Security** pra garantir que não restou crítico nem
> policy permissiva demais (`using (true)`). O servidor acessa o
> banco pela connection string direta, então RLS não quebra o
> servidor.

## Custo estimado (Ohio)

- **EC2 t3.small em Ohio**: US$ 0,0208/h ≈ **US$ 15/mês** +
  US$ 3,65 do IPv4 público (Elastic IP) + ~US$ 2,40 de disco
  (30 GB gp3) ≈ **US$ 21/mês**. Os créditos do Free Tier (até
  US$ 200 por até 6 meses) cobrem com folga.
- **Banda da VM**: 100 GB/mês grátis, depois ~US$ 0,09/GB (sai do
  crédito). Agora o relay de vídeo **passa pela VM** quando o P2P
  direto não fecha: a 8 Mbps, uma hora de sessão via relay consome
  ~3,6 GB de saída — a franquia dá pra ~27 horas/mês de relay, e
  cada hora extra custa ~US$ 0,32 de crédito. Em rede amigável o
  caminho é direto e não consome banda da VM.
- **Pages e Supabase**: planos gratuitos atuais. DuckDNS: grátis.

Ao fim dos 6 meses ou dos créditos, a conta Free da AWS é suspensa
(sem cobrança automática) ou vira paga por decisão sua — migrar pra
uma VPS barata é o caminho natural; o compose é o mesmo.

## Estado atual (2026-12-29)

Já feito: conta AWS Free com budget de US$ 40/mês (alertas 85% e
100%), instância `orbita-server` (t3.small, Ubuntu 24.04 LTS x86,
30 GB gp3, chave `Orbita`) lançada em Ohio, Elastic IP
**3.135.29.116** associado, DuckDNS `orbita-acesso-remoto`
apontando pra ele.

> ⚠️ **Passo pendente no console AWS:** a instância subiu só com
> 22/80/443. Pro coturn funcionar, abra **adicionalmente** no
> security group (`launch-wizard-1`), origem 0.0.0.0/0:
>
> | Porta | Protocolo | Para quê |
> |---|---|---|
> | 3478 | UDP | TURN (alocação) |
> | 3478 | TCP | TURN (fallback quando UDP é bloqueado) |
> | 49160–49200 | UDP | faixa relay do coturn |
>
> EC2 → instância → Security → security group → Edit inbound rules
> → Add rule (Custom UDP/TCP com as portas acima). Sem isso, o
> WebRTC só conecta onde o P2P direto fecha.

## 1. DuckDNS (subdomínio gratuito pra VM)

Feito: `orbita-acesso-remoto.duckdns.org` → Elastic IP. O container
`duckdns` do compose (perfil `duckdns`) mantém o IP atualizado com
o token da conta.

## 2. AWS (conta, budget e EC2)

Feito (ver "Estado atual"). Referência pra recriar:

1. Conta em <https://aws.amazon.com/free/> (plano Free: US$ 100 de
   crédito ao criar + até US$ 100 em atividades, por até 6 meses).
2. **Antes de criar qualquer recurso**, alerta de orçamento:
   **Billing and Cost Management → Budgets** — mensal de US$ 40 com
   alerta em 85%/100%.
3. Região **US East (Ohio) us-east-2** — a que o plano Free
   atribuiu; outras regiões pedem upgrade.
4. **EC2 → Launch instance**: nome `orbita-server`, **Ubuntu Server
   24.04 LTS** (x86, sem "Pro"), **t3.small**, chave `.pem`
   guardada, 30 GB gp3, security group:
   | Porta | Protocolo | Origem | Para quê |
   |---|---|---|---|
   | 22 | TCP | **My IP** | SSH (administração) |
   | 80 | TCP | 0.0.0.0/0 | Caddy (Let's Encrypt + redirect) |
   | 443 | TCP | 0.0.0.0/0 | HTTPS/WSS do servidor |
   | 3478 | UDP + TCP | 0.0.0.0/0 | TURN (coturn) |
   | 49160–49200 | UDP | 0.0.0.0/0 | relay do coturn |
   A 8080 do servidor **não** abre: só o Caddy fala com ele.
5. **Elastic IP**: alocar e associar à instância (sem ele o IP muda
   a cada reinício e o DuckDNS/coturn quebram).
6. Apontar o DuckDNS pro Elastic IP.

## 3. Subir servidor + Caddy + coturn na EC2

```bash
ssh -i sua-chave.pem ubuntu@3.135.29.116

# Docker
curl -fsSL https://get.docker.com | sudo sh
sudo usermod -aG docker $USER
# saia e entre de novo no SSH pra valer o grupo

git clone https://github.com/NatanOliveiraslv/Remote-desktop.git
cd Remote-desktop
git checkout feature/deploy-aws-cloudflare   # até o merge na main
cp .env.example .env
nano .env   # preencha tudo (ver comentários no arquivo)
docker compose --profile duckdns up -d --build
docker compose ps
curl https://orbita-acesso-remoto.duckdns.org/api/v1/health   # {"status":"ok"}
docker compose logs coturn   # deve subir sem erro de external-ip
```

Preenchendo o `.env`:

- `PUBLIC_HOST=orbita-acesso-remoto.duckdns.org`.
- `SPRING_DATASOURCE_*`: no Supabase, **Connect → Connection
  string → JDBC**, usando o **pooler** (porta 6543). Usuário no
  formato `postgres.<projeto>`.
- `JWT_SECRET` e `TURN_SECRET`: `openssl rand -hex 32` cada um
  (valores diferentes). O `TURN_SECRET` é compartilhado só entre
  servidor e coturn; client/agent recebem credencial efêmera
  (1 h) gerada em `GET /webrtc/ice-servers`, autenticado.
- `TURN_EXTERNAL_IP=3.135.29.116` (o Elastic IP — atrás do NAT da
  EC2 a VM só vê o IP privado, e o coturn precisa anunciar o
  público nos candidatos ICE).
- `GOOGLE_CLIENT_ID/SECRET`: os mesmos do dev.
- `CORS_ALLOWED_ORIGIN` e `FRONTEND_URL`: a URL do Pages (passo 4);
  se ainda não tiver, suba com um valor provisório e ajuste depois
  (`docker compose up -d` de novo pra aplicar).
- `DUCKDNS_SUBDOMAIN=orbita-acesso-remoto` e `DUCKDNS_TOKEN`.

**Google OAuth:** no Google Cloud Console, no client OAuth usado,
adicione em *Authorized redirect URIs*:
`https://orbita-acesso-remoto.duckdns.org/api/v1/login/oauth2/code/google`
(mantenha a de localhost pra continuar desenvolvendo).

## 4. Client na Cloudflare Pages

1. **Workers & Pages → Create → Pages → Connect to Git** e escolha
   o repositório (branch de produção: a do deploy até o merge).
2. Configuração de build:
   - **Root directory:** `remote-client`
   - **Build command:** `npm run build`
   - **Build output directory:** `dist`
3. **Environment variables** (Production):
   - `VITE_API_BASE_URL` = `https://orbita-acesso-remoto.duckdns.org/api/v1`
4. Deploy. O endereço sai como `https://<projeto>.pages.dev`.
5. Volte no `.env` da EC2: `CORS_ALLOWED_ORIGIN` e `FRONTEND_URL`
   com essa URL exata (sem barra no final) e rode
   `docker compose up -d` pra aplicar.

Cada push na branch de produção republica o client sozinho. (O
Pages não pede cartão; só o TURN gerenciado pedia — por isso o
coturn.)

## 5. Agent apontando pra produção

Sem tela de servidor, como sempre — a URL entra por configuração:

- **Teste rápido:** defina a variável de ambiente antes de rodar:
  ```powershell
  $env:ORBITA_SERVER_URL = "https://orbita-acesso-remoto.duckdns.org"
  cargo run --release -p agent-desktop
  ```
- **Build de distribuição:** embuta no executável:
  ```powershell
  $env:ORBITA_SERVER_URL = "https://orbita-acesso-remoto.duckdns.org"
  cargo build --release -p agent-desktop
  ```
  (a mesma variável serve nos dois casos; em tempo de execução ela
  tem prioridade sobre a embutida). Sem a variável, o agent usa
  `localhost:8080`, como no desenvolvimento.

Atenção: o cadastro do computador é por servidor. Apontando pra
produção, o Órbita pede login/cadastro de novo e cria um computador
novo na conta — o de localhost continua existindo no banco, só fica
offline.

## 6. Teste de ponta a ponta

1. Abra `https://<projeto>.pages.dev`, entre na conta (e-mail/senha
   e Google).
2. Rode o agent com `ORBITA_SERVER_URL` (passo 5) e confira o
   computador **online** na lista.
3. Conecte de outra rede (ex.: celular no 4G, Wi-Fi desligado):
   PIN, tela, input, arquivos.
4. Pra provar o relay: no console do navegador, as linhas
   `[webrtc] stats` mostram o tipo do candidato — `relay` indica o
   coturn da EC2 em uso; `docker compose logs coturn` na VM mostra
   a alocação. Em rede amigável o caminho direto (srflx/host) é o
   esperado e melhor; o TURN é a rede de segurança pras redes que
   bloqueiam P2P. Se o relay não fechar, confira primeiro as
   portas 3478/49160–49200 no security group e o
   `TURN_EXTERNAL_IP` no `.env`.
5. Acompanhe o consumo de créditos/banda no **Billing** da AWS (o
   budget avisa por e-mail) — relay pesado aparece como tráfego de
   saída da EC2.
6. PIN errado continua mostrando "PIN incorreto" sem reconectar —
   comportamento não muda com o deploy.

## 7. Atualizar depois

- **Servidor/coturn:** na EC2, `git pull && docker compose up -d --build`.
- **Client:** push na branch → Cloudflare republica.
- **Agent:** rebuild com a variável (passo 5).

## 8. Quando tiver domínio próprio

1. Aponte `app.seudominio.com` pro Pages (custom domain no painel
   da Cloudflare) e `api.seudominio.com` (registro A) pro Elastic
   IP.
2. No `.env`: `PUBLIC_HOST=api.seudominio.com` (o realm e as URLs
   TURN acompanham sozinhos; `TURN_EXTERNAL_IP` continua o Elastic
   IP), `CORS_ALLOWED_ORIGIN`/`FRONTEND_URL=https://app.seudominio.com`;
   `docker compose up -d` (o Caddy emite o certificado novo sozinho;
   o perfil duckdns pode sair).
3. No Pages: `VITE_API_BASE_URL=https://api.seudominio.com/api/v1`
   e redeploy.
4. No Google: adicione o redirect URI do domínio novo.
5. No agent: rebuild com `ORBITA_SERVER_URL=https://api.seudominio.com`.

## Limites honestos

- Créditos da AWS duram até 6 meses; depois a conta Free suspende
  (sem cobrança automática) ou vira paga (~US$ 21/mês em Ohio, ou
  migrar pra VPS barata — mesmo compose).
- Relay consome banda da VM: 100 GB/mês grátis, depois
  ~US$ 0,09/GB no crédito. Credenciais TURN só são emitidas pra
  usuário/agent autenticados e expiram em 1 h; o coturn tem tetos
  de banda/quota e nega relay pra rede interna.
- Servidor em Ohio, banco no Brasil: ~100 ms a mais em
  sinalização/consultas (vídeo P2P não é afetado; via relay, o
  caminho passa por Ohio).
- Sem backup da VM: o estado que importa (banco) está no Supabase;
  a VM é descartável e recriável pelo passo 3.
