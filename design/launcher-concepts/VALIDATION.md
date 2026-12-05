# Validação das propostas — 2026-12-03

- JavaScript verificado com `node --check app.js`.
- GSAP 3.15.0 carregado localmente, confirmado no navegador.
- Edge/Chromium headless: os três conceitos, perfis e campos de configuração,
  Rich Presence, Escape, persistência local e simulação de preparação funcionaram.
- Nenhum erro JavaScript; nenhum aviso de alvo GSAP ausente após trocar as artes.
- Sem overflow horizontal em 320, 390, 1024 e 1440 px na primeira validação;
  320 e 390 px revalidados após a direção GTA VI.
- Três imagens oficiais carregadas com dimensões não nulas, verificadas no navegador.
- `prefers-reduced-motion: reduce` testado: preparação conclui sem animação prolongada.
- Capturas desktop e mobile inspecionadas/guardadas fora do código, em
  `P:\Orla-runtime\evidence\gta-design-*.png`.

Esta validação cobre a interface HTML, não desempenho, fidelidade gráfica,
jogabilidade, pontuação Portwatch ou publicação de atividade no Discord.

O bridge nativo `apps/orla/src/launcher/presence.rs` compilou no build diag;
seu teste de preservação de identidade/configuração passou. A conexão real do
companion ao Discord ainda precisa ser observada durante uma execução nativa.
