# Orla — Aurora desktop

Launcher local em Electron 45, com interface Aurora, PT-BR/EN persistidos,
componentes próprios (seletores, tooltips, switches e perfis), ícones Lucide e
marcas Discord/Steam do Simple Icons. A única imagem do Orla anterior reutilizada
é a logo autorizada. As artes e a logo GTA VI são da galeria oficial Rockstar.

## Executável local

Build atual: `P:\Orla-runtime\releases\Orla-0.2.2\win-unpacked\OrlaLauncher.exe`.
Mantenha a pasta completa; o executável depende de resources e DLLs ao lado dele.
Feche uma versão anterior do Orla antes de abrir o novo build.
O pacote leva dois motores com o mesmo nome de arquivo: `resources/native/Orla.exe`, o normal, sem as medições internas, usado para jogar, e `resources/native/diag/Orla.exe`, o de medição, usado só com Medir o desempenho ligado. Se o de medição faltar, o Aurora usa o normal e avisa. O nome é o mesmo para os dois dividirem o cache de pipelines do driver da AMD, que é separado por nome de executável.

Desenvolvimento: `npm ci`, `npm start` (127.0.0.1:4173), `npm run desktop`.
Passos para empacotar, nesta ordem, no mesmo checkout:
0. Opcional, a lista de pipelines incluída: crie a pasta `target\pipelines`, abra o Aurora com `ORLA_ENGINE` apontando para `target\release\Orla.exe` (`npm run desktop`) e use Biblioteca, Exportar lista, salvando nessa pasta como `orla-pipelines.orlalist`. Um motor mais antigo que esta versão recusa o pedido de exportação sem aviso. `cargo clean` apaga a pasta.
1. `cargo build --release -p orla`: o motor normal, em `target/release/Orla.exe`.
2. `cargo build --profile diag -p orla --features diagnostics`: o motor de medição, em `target/diag/Orla.exe`.
3. `npm run build` (em `design/launcher-concepts`). O `prebuild` roda `node engines-check.js` e para o empacotamento com erro se: o motor normal faltar; um dos motores não tiver o carimbo `Orla.stamp` ao lado; os dois carimbos forem diferentes; ou uma pasta empacotada ao lado de `native/Orla.exe` (por exemplo `D3D12`) não tiver a cópia em `native/diag`. Motor de medição ausente e lista de pipelines ausente são só avisos.

O carimbo `Orla.stamp` é escrito pelo `build.rs` do `orla` a cada compilação, ao lado do executável, e guarda uma impressão digital do código-fonte (crates, apps, Cargo.toml e Cargo.lock; sem testes nem arquivos .md). Compilar os dois motores do mesmo checkout dá o mesmo carimbo; a data dos arquivos não conta mais. Se o carimbo faltar ou diferir, recompile o motor apontado na mensagem.
Se um dia uma pasta como `D3D12` for empacotada ao lado do motor normal (`native/D3D12`), declare também `native/diag/D3D12` em `extraResources`: o motor procura essas pastas ao lado do próprio executável.
Em desenvolvimento, o Aurora usa o motor de `ORLA_ENGINE`, ou `P:/Orla-runtime/bin/Orla.exe`, para tudo. Os caminhos de output/extraResources são deste ambiente.

## Integração real

Biblioteca localiza/seleciona game_scarlett_master.exe. Seu espaço grava opções no
backend. O bridge envia uma requisição TOML tipada ao motor, que utiliza Choices e
job_env nativos. FSR, qualidade, cap, FG, RT, HUD, preparação, janela e intro chegam
às opções efetivas. Não há progresso de shader ou FPS simulado.

Cada tentativa tem launches/<id>/run.json, request.toml, stdout.log e stderr.log.
O registro associa as pastas de sessões nativas com effective-settings.toml,
runtime.log, frames.csv, samples.csv e saída/checkpoints. Dados ficam fora do repo.
O companion Rich Presence existente é copiado/configurado fora do jogo original,
usa a logo GTA VI e acompanha as fases da sessão. Companion iniciado não significa
confirmação de publicação no Discord.

## Steam e controle

Seu espaço → Conexões → Steam permite cadastrar Orla como jogo não Steam, abrir
pela Steam ou abrir Big Picture. Cadastro é opt-in, com validação do VDF e backup.
Se Steam estiver aberta, há confirmação antes de solicitar encerramento normal;
nunca é forçada a finalização. Outros atalhos são preservados byte a byte.
Cadastro real na biblioteca deste usuário NÃO foi executado durante os testes.

Direcional/analógico navega, A seleciona, B retorna, LB/RB troca abas, gatilhos
rolam. A leitura usa Gamepad API padrão, compatível com emulação de gamepad do
Steam Input. O usuário escolhe Gamepad nas configurações Steam do atalho.
Não usa a API Steamworks nativa nem afirma certificação Steam Deck.

## Verificação e limites

`npm test`: 7 testes de bridge e persistência de atalhos.
`node ui-check.js`: interface, idioma, seletores/teclado, tooltip, dock inferior,
controle simulado, mobile e restrições de origem/token. Usa pasta isolada.
Steam VDF real lido e reconstruído em memória sem alterar a biblioteca: 6 atalhos
preservados; proposta com Orla totaliza 7. Auditoria npm de produção: zero alertas.

Motor traduziu 25.985 shaders com zero falhas em 250 s. Primeiro warm revelou
pasta de pipelines ausente: corrigido em warm.rs; repetição terminou com código 0,
sem pipelines conhecidos ainda (dependem das execuções do jogo).
Não foram verificados nesta etapa gameplay/FPS, controle físico, boot efetivo
pela Steam ou publicação real do Rich Presence no Discord. A inspeção desktop
foi interrompida pelo usuário com Esc; a compilação final terminou por CLI.

Evidências: P:/Orla-runtime/evidence. Arte/fontes externas precisam de internet;
logo GTA VI é armazenada no cache externo. GSAP e ícones estão no pacote.
Licenças dos ícones em assets/. Referências Steam:
https://help.steampowered.com/en/faqs/view/4B8B-9697-2338-40EC
https://partner.steamgames.com/doc/features/steam_controller/steam_input_gamepad_emulation_bestpractices

## Refinamento visual 0.2.1

Removida a faixa lateral da navegação selecionada. Estados por preenchimento
discreto e peso tipográfico; menos contornos, sombras, gradientes e cartões
aninhados. Seletores e tooltips com superfícies sólidas; títulos de configurações
mais diretos. Arte GTA VI, PT-BR/EN, controles e foco de teclado preservados.
Interface validada em desktop/mobile; CSS empacotado conferido contra o fonte.

## Correção 0.2.2

Navegação selecionada sem faixa lateral, contorno, sombra ou fundo de cartão.
Desktop compara o hash da interface com o servidor local e não reutiliza uma
interface de build diferente; uma sessão ativa é preservada. Build 0.2.2 aberto
e inspecionado no aplicativo nativo em Seu espaço: Gráficos sem a borda.

## Atualização 0.2.3

Nota: o fluxo descrito nesta seção é histórico. Na 0.2.6, Vamos inicia diretamente
shaders + todos os pipelines catalogados; escolhas parciais ficam na manutenção.

Vamos abre uma escolha antes de iniciar o jogo: todos os pipelines conhecidos,
metade dos pendentes, usados em sessões anteriores ou compilação sob demanda.
Todas as opções verificam/traduzem shaders necessários; caches são preservados.
A preparação não pode antecipar pipelines que o jogo ainda não descobriu.

Seu espaço → Interface configura as teclas de menu, captura de mouse, FPS e
ajuda. Defaults F1/F2/F3/F4; teclas repetidas são trocadas na UI e rejeitadas
no protocolo. A faixa de ajuda é independente do HUD. FPS e carregamento usam
superfícies compactas; a atividade de pipelines continua visível durante o jogo.
Cursor de espera herdado volta à seta, preservando captura e cursores especiais.

A versão do pacote aparece no rodapé e na janela desktop. Cada run.json inclui
versão e hash da interface; o log registra modo de warm-up e contagens do cache.
Build e evidências: P:/Orla-runtime/evidence. Instalação Steam permanece em
P:/Orla-runtime/releases/Orla-Steam/win-unpacked/OrlaLauncher.exe.
