# ![Orla](docs/media/orla-banner.png)

**Português (Brasil)** · [English](README.en.md)

O Orla reúne um motor de compatibilidade Direct3D 12 e o launcher Aurora para testar GTA VI no Windows.

[Jogar pela Steam](#jogar-pela-steam) · [Versão 0.3.3](#novidades) · [Compilar](#compilar)

## Jogar pela Steam

Você precisa do pacote do Aurora para Windows e de uma cópia local do jogo. O motor requer Windows x64, CPU com AVX2 e uma GPU Direct3D 12 com Shader Model 6.6 e mesh shaders.

1. Abra `OrlaLauncher.exe` na pasta do pacote. Em **Biblioteca**, selecione o executável da sua instalação do jogo.
2. Em **Seu espaço → Conexões**, escolha **Adicionar Orla à Steam**. Na biblioteca da Steam, abra **Orla**. Para jogar com controle, ative o Steam Input no atalho.
3. No Aurora, clique em **Vamos?**. A primeira preparação traduz os shaders encontrados e aquece os pipelines conhecidos para a sua GPU. O motor pode descobrir outros pipelines durante a partida e registrá-los para o próximo início.

| Atalho padrão | Durante a partida |
| --- | --- |
| **F1** | Abre o menu do Orla |
| **F2** | Alterna o controle do mouse |
| **F3** | Alterna o painel de FPS: simples, completo, desligado |
| **F4** | Mostra ou oculta a faixa de atalhos |
| **F9** | Salva uma captura do quadro em tamanho cheio, com o HUD, em `screenshots` na pasta do Orla |

O launcher permite remapear as quatro teclas. Cada sessão grava logs locais. A vinculação ao Fluxer e o envio do relatório de cada partida são opcionais.

## Primeira abertura

Na primeira vez, o Orla só consegue preparar os pipelines que deduz dos arquivos do jogo. Os demais ele descobre quando o jogo pede, e compila na hora. Enquanto isso a tela pode ficar preta, com o HUD do jogo visível e o cartão **Preparando pipelines** mostrando quantos faltam.

1. Clique em **Vamos?** e aguarde a preparação. O jogo abre sozinho no fim.
2. Deixe o jogo aberto por cerca de 5 minutos, mesmo com a tela preta. O Orla registra cada pipeline que o jogo pede.
3. Feche o jogo e clique em **Vamos?** de novo. A preparação agora inclui o que foi registrado, e a imagem aparece desde o início.

Cada lugar novo do mapa pode pedir pipelines que ainda não foram vistos. Eles entram na preparação da abertura seguinte.

## Novidades

**0.3.3** · 5 de dezembro de 2026
- **Painel de FPS.** Agora fica no canto superior esquerdo e tem dois modos: Simples mostra FPS, tempo de quadro, resolução, upscaler e geração de quadros; Completo mostra também 1% low, 0.1% low, GPU, cópias por quadro e VRAM. O modo de cada partida é escolhido no Aurora.
- **Números do painel.** O FPS conta o último segundo, e o 1% low e o 0.1% low contam o último minuto.
- **Distância de desenho.** Ajuste novo em Gráficos com três escolhas: Console, Reduzida e Mínima. As duas últimas desenham menos objetos ao longe; coisas distantes aparecem mais tarde, e a sessão sai do teste padrão do Portwatch.
- **Ajustes extras.** Campo novo em Gráficos, para testes, com pares NOME=valor separados por ponto e vírgula. Nomes que mudam pastas, arquivos ou programas são recusados, e o perfil passa a Personalizado. Ligar o ORLA_COUNTED_LOOPS e desligar de novo prepara os shaders mais uma vez em cada troca: ao ligar, uma vez, e ao desligar, outra vez. Na primeira partida depois de desligar, o jogo refaz todos os programas, e isso leva mais ou menos o mesmo tempo de uma versão nova do tradutor.

- **Ritmo suave.** Ajuste novo em Gráficos que segura os quadros que chegam cedo demais, para o intervalo entre eles ficar parecido e o engasgo diminuir. Pode custar um pouco de FPS.
- **Otimizações experimentais.** Ajuste novo que liga atalhos na preparação dos quadros ainda não medidos em todas as placas. Desligado por padrão.
- **Medir o desempenho.** Ajuste novo em Gráficos que anota, enquanto você joga, onde o processador gasta tempo e grava na pasta da sessão. Custa um pouco de FPS; desligado por padrão. Enquanto estiver ligado, uma linha perto do **Vamos?** avisa.
- **Dois motores.** O pacote traz o motor normal, sem as medições internas, para jogar, e o motor de medição, usado só com Medir o desempenho ligado. Se o motor de medição faltar, o Aurora usa o normal e avisa.
- **Lista de pipelines.** Em Biblioteca, dá para exportar a lista de pipelines que o seu PC já conhece e importar a de outra pessoa. Se o pacote trouxer uma lista, o Aurora a adiciona na primeira preparação; dá para desligar em Biblioteca. A lista tem só identificadores e ajustes, nunca shaders nem arquivos do jogo, e o que não existir na sua cópia do jogo fica de fora. Importe apenas listas de pessoas em quem você confia: uma lista importada entra no seu catálogo de forma permanente e o jogo passa a preparar todas as receitas dela.
- **Radeon Software.** A cada partida, o Aurora encerra os processos em segundo plano do Radeon Software, que ocupam memória da placa ao lado do jogo, e anota no registro da sessão o que fechou. Se o Windows não deixar, a sessão diz o que fazer. Ligado por padrão; desligue em Gráficos.
- **Memória virtual.** Ao iniciar a partida, o Aurora confere quanta memória virtual o Windows ainda tem. Se for pouca para uma partida longa, a sessão mostra um aviso com o que fazer: fechar programas, reiniciar o PC ou aumentar o arquivo de paginação. O aviso não impede o jogo.
- **Reaproveitar texturas.** A ajuda agora diz o que a opção ocupa: até cerca de 4 GB de RAM durante o jogo e uma pasta no disco que cresce a cada partida.
- **Antes de jogar.** Na primeira abertura o Aurora mostra um aviso para conectar ao Fluxer, ligar o Rich Presence e escolher o envio dos relatórios, que vem ligado e só acontece com uma conta vinculada.
- **Memória.** O uso da memória da placa de vídeo e da RAM volta à política anterior: o motor guarda mais coisas por mais tempo e recarrega menos. A Memória máxima continua igual.
- **Água.** O mapa que diz para onde a água corre também volta para a memória do jogo, como os outros mapas do oceano.
- **Pouca memória virtual.** Quando o Windows fica com pouca memória virtual livre, o Orla devolve memória em intervalos cada vez maiores, e não mais a cada segundo.
- **Sombras no menu F1.** Mudar a qualidade das sombras do sol e das luzes no menu F1 agora vale a partir da próxima partida, e o menu avisa ao aplicar.

**0.3.2** · 4 de dezembro de 2026

- **Relatório completo.** Com a sua permissão, o Aurora envia depois de cada partida o desempenho, o modelo da placa de vídeo e do processador, a memória, a versão do Windows e os ajustes usados. Quem já enviava resumos precisa aceitar de novo.
- **Atualização automática.** A partir desta versão o Aurora procura versões novas ao abrir, baixa o pacote assinado e o instala quando você confirma, sem mexer nos seus ajustes nem no cache.
- **Cargo de verificado.** Vincular o launcher à conta do Fluxer dá o cargo de verificado no servidor do Orla; desvincular o remove.

**0.3.1** · 4 de dezembro de 2026

- A faixa de atalhos mostra a tecla de captura (F9).

**0.3.0** · 4 de dezembro de 2026

- **Base nova do motor.** O Orla passa a acompanhar a versão atual do VIctory, com as correções de luz ambiente, de carroceria de veículos e de engasgos na compilação de pipelines.
- **Captura em tamanho cheio.** A tecla F9 salva o quadro como o motor o apresenta, com o HUD, na pasta `screenshots`.
- **Menu do jogo.** O menu F1 é uma faixa na parte de baixo da tela, com as opções à esquerda e a explicação de cada uma à direita.
- **Memória máxima.** Uma opção do Aurora deixa o motor usar a placa até 94% do que o Windows libera e manter os caches enquanto sobrar 10% de RAM.
- **Imagem.** Cores fora do alcance do alvo deixam de virar preto, e uma textura que ainda não chegou inteira aparece pelo primeiro nível completo.
- **Relatório.** A média de FPS de uma sessão conta só os quadros de dentro do jogo.

**0.2.14** · 3 de dezembro de 2026

- O motor reúne pedidos simultâneos de uma mesma cópia de buffer. Uma alocação antiga perde a validade quando o jogo reutiliza o endereço para outro recurso.
- Em Gráficos ou Preparação, você pode guardar até 4 GiB de níveis de textura para outras partidas. O cache confere a integridade dos arquivos e ignora combinações de níveis que identificaram imagens diferentes. A opção vem desligada.
- O launcher conta as receitas de pipeline em uma passagem. Processos que terminam sem novas descobertas gravam seus logs sem reler todo o catálogo de partidas anteriores.

**0.2.13** · 3 de dezembro de 2026

- O pré-carregamento distribui as threads selecionadas entre os processos que têm pipelines para preparar. O log mostra quantas threads cada processo recebe, inclusive quando faltam poucos pipelines.
- Cada processo consulta as receitas diretamente numa cópia do catálogo. Se um arquivo estiver ilegível, a preparação informa o erro e preserva o trabalho já confirmado.
- A telemetria registra a duração de cada lote de atualização de texturas na janela em que ele termina.

**0.2.12** · 3 de dezembro de 2026

- Ao preparar o jogo, o motor confere quais arquivos locais podem conter shaders. Adições, remoções e mudanças no tamanho ou na data de modificação desses arquivos pedem uma nova varredura. O cache conserva as traduções que continuam válidas.
- Uma atualização só da versão do launcher preserva a identificação do tradutor. Mudanças no tradutor e nas suas dependências acionam uma nova verificação.

**0.2.11** · 3 de dezembro de 2026

- O jogo e a preparação em segundo plano coordenam suas gravações no cache de shaders. A leitura confere se o registro pertence ao shader solicitado, inclusive em caches de versões anteriores.
- A thread que envia comandos à GPU pode ajudar a concluir o próprio lote. Os workers continuam processando os lotes das outras threads.
- Ao concluir um benchmark, o motor grava a biblioteca de pipelines e o resumo da sessão antes de encerrar.

**0.2.10** · 3 de dezembro de 2026

- O motor registra a ordem em que a partida pede pipelines gráficos e de computação. O próximo pré-carregamento usa esse histórico com o mesmo executável do jogo e a mesma versão do Orla.
- Uma leitura parcial durante o streaming preserva a identidade dos mips já enviados à GPU. Isso permite enviar uma textura preta legítima quando todas as páginas chegam.
- O diagnóstico distingue desenhos perdidos de efeitos desativados pelo perfil. Os testes de câmera podem medir cada giro separadamente.

**0.2.9** · 3 de dezembro de 2026

- **Entrada antecipada.** Quando pelo menos metade dos shaders e metade dos pipelines da preparação estiverem prontos, você pode entrar no jogo e continuar a preparação em segundo plano. Também pode esperar pelo lote completo.
- **Diagnóstico.** O launcher nativo identifica o Orla nos avisos e abre a pasta de sessões para consultar os logs.
- **Memória de vídeo.** O motor libera os recursos que a GPU já terminou de usar mesmo quando os workers entregam os lotes fora de ordem.

**0.2.8** · 3 de dezembro de 2026

- **Texturas em movimento.** Para texturas 2D compatíveis, o motor compara os níveis de detalhe e envia à GPU apenas os que mudaram. Um teste em Direct3D 12 conferiu o conteúdo dos nove níveis após duas atualizações.
- **Primeiro cenário.** A preparação agora encontra shaders de computação nos arquivos locais e registra as receitas dos pipelines antes do primeiro uso. A primeira abertura após atualizar também confere os registros de cache anteriores.
- **Leitura de dados.** O motor informa quantos bytes a descompactação produziu e preserva o restante da textura quando uma leitura termina mais cedo.
- **HUD.** O FPS e o tempo de quadro ficam no topo central. O indicador de preparação acompanha a atividade do motor e desaparece quando a fila fica ociosa.

Para comparar duas builds, use o mesmo save, câmera e perfil gráfico. Informe a versão, a GPU, o driver, se o cache já estava preparado e se o problema apareceu parado ou em movimento.

## Desempenho

Medições da versão 0.2.22 em três cenas de um roteiro curto, com saída 3840 × 2160, FSR 4 Qualidade (entrada 2560 × 1440), sem geração de quadros e sem ray tracing. A 0.3.0, sobre a base nova, ainda não foi medida em jogo.

| Cena | FPS |
| --- | ---: |
| Interior | 25,3 a 26,3 |
| Varanda, câmera parada | 20,4 a 20,8 |
| Varanda, girando a câmera | 17,4 a 17,6 |
| Média das seis medições | 21,3 |

Máquina de teste: AMD Radeon RX 9070 (driver 32.0.32029.2010), AMD Ryzen 7 5800X3D, 64 GB de RAM, Windows 11.

## Compilar

Use PowerShell no Windows, Rust com o toolchain fixado no projeto, Visual Studio Build Tools com **Desenvolvimento para desktop com C++**, e Node.js 24 com npm. A partir da raiz do repositório, estes comandos compilam o motor e abrem o Aurora em desenvolvimento.

```powershell
cargo build --locked --profile diag -p orla --bin Orla --features diagnostics
$env:ORLA_ENGINE = (Resolve-Path 'target/diag/Orla.exe').Path
Set-Location design/launcher-concepts
npm ci
npm run desktop
```

Para empacotar o Aurora, compile também o motor normal com `cargo build --locked --release -p orla --bin Orla` e execute `npm run build` em `design/launcher-concepts`. O pacote fica em `dist/win-unpacked` e inclui `OrlaLauncher.exe`, o motor normal em `resources/native/Orla.exe` e o motor de medição em `resources/native/diag/Orla.exe`. Mantenha o diretório completo ao copiá-lo. Para escolher outra saída, use `npm run build -- --config.directories.output=CAMINHO`.


## Licença

O motor do Orla é baseado no VIctory. Licença [GPL-3.0-or-later](LICENSE).
