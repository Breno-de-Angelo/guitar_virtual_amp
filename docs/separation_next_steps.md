# Separação de fontes: diagnóstico, literatura e próximos passos

Data: 2026-12-01. Complementa a Seção 6 de `docs/papers/tablature-transcription/` e as entradas
"Several guitars", "How many guitars and voices" e "Separator comparison" de
`docs/transcription_roadmap.md`. Números marcados **[medido]** vêm desses documentos (rodados
neste repositório); **[reportado]** vêm de artigos; **[esperado]** são hipóteses a testar.

## Resumo

1. O problema que aparece na tab ("canal sujo" ou "instrumento cortado") é, na maior parte,
   **contar e atribuir partes**, não separar melhor o stem de guitarra. O separador (BS-RoFormer
   SW) já é o melhor baixável; o que erra é a cascata que decide quantas guitarras/vozes existem
   com limiares por música.
2. Há uma perda concreta no código atual: quando a faixa "solo" é rejeitada, a parte base é
   transcrita do stem *rítmico* (guitarra − lead), então **as notas que o modelo lead/rhythm
   tirou da guitarra somem da tab** (`transcribe_guitars`, `mod.rs:703`). Corrigir isso é barato.
3. A literatura não tem um método pronto para "quantas guitarras e quem toca cada nota" em
   rock/pop. Os ingredientes existem em áreas vizinhas: contagem de falantes (diarização com
   *attractors*), clustering de notas por instrumento, separação condicionada por partitura e
   dados contrafactuais. Juntá-los para guitarra, com o sintetizador + cadeia de amp do próprio
   app gerando dados e condicionamento, é o caminho com chance real de passar do estado da arte
   (que hoje, para essa tarefa, é basicamente inexistente).

## 1. Diagnóstico: o que os números já dizem

| Sintoma | Medida | Onde |
|---|---|---|
| Stem de guitarra sujo/borrado | F50 cai de 0,825 (guitarras isoladas) para 0,695 no stem SW; 0,77 → 0,60 em guitarra distorcida **[medido]** | Separator comparison |
| Nenhum separador baixável ajuda | 9 candidatos do leaderboard do MVSep, overlap/TTA: ≤ +0,09 dB, ≤ +0,006 F50 **[medido]** | idem |
| Número de guitarras errado | 57% das 222 janelas do MoisesDB com a contagem certa **[medido]** | How many guitars |
| "Guitarra solo" falsa | 54% das músicas com uma guitarra ganham uma segunda faixa: o modelo lead/rhythm separa os *fills* do mesmo guitarrista **[medido]** | idem |
| Três guitarras | 0% de acerto; o pan split acha a terceira em metade, mas nada diz quando usá-lo **[medido]** | idem |
| Vozes | 34 faixas "Voz 2" falsas em 128 músicas sem backing **[medido]** | idem |
| Distorção perde notas | recall 0,26 nas músicas distorcidas com tab alinhada **[medido]** | Real songs with aligned tabs |
| Sinais feitos à mão | 24 features de stem/nota, regressão logística e boosting não batem a regra fixa; melhor AUC 0,61 **[medido]** | idem |

Daí três erros distintos, que pedem remédios diferentes:

- **Sujo (vazamento):** teclado, synth e voz no stem de guitarra; ou a outra guitarra dentro de
  uma faixa. Hoje só medido de forma indireta (F50).
- **Cortado (fragmentação):** uma guitarra vira duas faixas, ou perde notas para um stem que é
  descartado. Não há métrica que isole isso: o F1 por guitarra com atribuição um-para-um mistura
  os dois erros.
- **Fundido (sub-contagem):** duas guitarras rítmicas no mesmo ponto do estéreo, ou a terceira
  guitarra, ficam numa faixa só.

E três causas estruturais:

1. **Decisão por música, não por trecho.** Um solo existe em alguns compassos; um guitarrista
   alterna riff e acorde. A regra decide "tem faixa solo ou não" para a música inteira.
2. **Cascata não conservativa.** O stem rítmico é `guitarra − lead`. Se o lead é descartado, ou
   as notas dele caem fora das janelas ativas (`gate_lead_notes`), essas notas não estão em
   faixa nenhuma. Se é mantido, o vazamento entre os dois stems gera notas duplicadas.
3. **Contagem por limiar em features de baixo nível.** Já foi exaustivamente tentado; o próprio
   roadmap conclui que "precisa de um modelo treinado para contar guitarras".

### Achado no código (verificado)

`transcribe_guitars` (`guitar_core/src/transcribe/mod.rs:703`): com o modelo lead/rhythm, a parte
base sempre vem de `mid(&split.rhythm)`. Quando o lead é rejeitado (share < 3%, < 20 notas após o
gate, ou concorda com a base), a função retorna só a parte base, transcrita do stem rítmico, então
o que o modelo pôs no lead (justamente os *fills* de um guitarrista só, o caso de 54% das músicas
de uma guitarra) é perdido. A tabela "Rhythm stem only" do estudo mede a *contagem* (99% certa em
músicas de uma guitarra), mas não o recall de notas dessa escolha contra o stem inteiro. As vozes
não têm esse problema: sem backing, a voz usa o stem vocal inteiro.

## 2. Mapa da literatura

| Linha | Trabalhos | O que oferece | Limite para nós |
|---|---|---|---|
| Separadores de stems fixos | HT Demucs; BS-RoFormer, Mel-Band RoFormer; MSR Challenge (ICASSP 2026) | Melhor qualidade de sinal; todos os times do MSR usam transformers band-split **[reportado]** | Um stem para todas as guitarras; não contam nada |
| Separação por consulta | Banquet (ISMIR 2024); consulta por região hiperelipsoidal (2025); SAM Audio (Meta, dez/2025, prompts de texto, clique e intervalo de tempo) | Alvos finos ("guitarra acústica limpa"); SAM Audio melhora quando se dá o *intervalo* onde a fonte toca **[reportado]** | Consulta por classe, não por *instância*: duas guitarras elétricas continuam juntas. SAM Audio precisa de prompt e não aceita áudio como prompt |
| Descoberta de fontes | MuS3D, "Music Source Separation via Stem Discovery" (set/2026, submetido ao ICASSP 2027) | Descobre iterativamente quais fontes estão ativas e então separa; empata com consultas manuais nas fontes detectadas **[reportado]** | Por classe; sem números de contagem no resumo; sem guitarra em foco |
| Hierárquica | Manilow et al., ISMIR 2020 | Separar em vários níveis (guitarras → guitarra X) com pouco dado fino | Pré-transformer; não conta |
| Número desconhecido de fontes (fala) | Nachmani et al. 2020; Multi-decoder DPRNN (Zhu et al. 2021); separação recursiva "uma por vez" (Kinoshita 2018, Takahashi 2019); EEND-EDA com *attractors* (Horiguchi 2020) | Cabeças de contagem e atratores que geram K saídas, K estimado | Fala; fontes sem a correlação rítmica/harmônica da música |
| Mesmo instrumento | GuitarDuets (ISMIR 2024): duetos de violão clássico, Demucs com PIT + transcrição conjunta; SpaIn-Net 2022 (condicionado à posição estéreo) | Mostra que **notas verdadeiras ajudam muito o separador e notas preditas pouco** **[reportado]**; condicionamento espacial ajuda em duas guitarras | Clássico, dois violões, contagem conhecida |
| Condicionado por partitura | "Transcription Is All You Need" (2020); Tunturi et al. 2025 (máscara só da partitura generaliza melhor sintético→real); SCISSOR (set/2026: consulta por quadro a partir da partitura, robusta a notas faltando); NoteSep (set/2026: separa nota a nota e realoca energia entre notas simultâneas, SI-SDR 7,39 vs 2,49 dB) | Partitura como consulta por instância; robustez a partitura errada | Assume partitura dada e instrumentos conhecidos |
| Atribuição de notas a partes | Tanaka et al. ISMIR 2020 (clustering esférico profundo de pitchgram + espectrograma); Li & Zhu, TISMIR 2026 (clustering por nota); Lordelo et al. 2021 (atribuição condicionada ao pitch) | Exatamente a forma de saída que a tab precisa: cada nota → uma parte | Número de partes ainda é *dado*, não estimado |
| Auto/não-supervisionado | MixIT (Wisdom 2020); MixIT como pré-treino para música (Saijo & Bando 2025) | Treinar em áudio sem stems | Sobre-separação; definição de "fonte" ambígua |
| Generativo | MSDM (ICLR 2024); GuideSep (ISMIR 2025, guiado por melodia cantarolada); FLOMSS (2026); SAM Audio | Guiar por melodia/máscara; refinar artefatos | Métricas de sinal desfavoráveis; caro |

**A lacuna:** ninguém estima o *número de partes de guitarra* numa mixagem de rock/pop e atribui
cada nota a uma delas. GuitarDuets é o mais próximo, com contagem conhecida e violão clássico.
O grupo de Tanaka e Li & Zhu fazem a atribuição, com contagem conhecida. A fala resolve a
contagem, sem música. É aí que vale apostar.

## 3. Propostas

Ordenadas por retorno esperado / custo. Toda proposta é medida no mesmo protocolo (seção 4).

### P0. Rápidas (dias), sem treinar nada

**P0.1 Métricas que enxergam "sujo" e "cortado".** No `eval_guitar_split` e no espelho Python
(`~/.cache/gva_test/split_work/auto/`), além de contagem e F1 por guitarra:
- *Pureza* (B-cubed precision por nota): das notas de uma faixa, quantas são da guitarra
  dominante dela. Mede "sujo".
- *Completude* (B-cubed recall por nota): das notas de uma guitarra de referência, quantas estão
  na sua faixa principal. Mede "cortado".
- *Conservação*: recall da união das faixas de guitarra contra o recall do stem inteiro
  transcrito. Mede notas perdidas pela cascata.
- *Contaminação por outro instrumento*: notas das faixas de guitarra que casam com notas dos
  stems isolados de teclado/voz/synth do MoisesDB (transcritos com Basic Pitch).
- Mesma coisa para as vozes (MoisesDB separa voz principal e backing).

**P0.2 Não jogar fora as notas do lead.** Quando o lead é rejeitado, transcrever o stem de
guitarra inteiro como a parte única (custo: uma passada a mais do CRNN só nesse caso; ou decidir
o lead *antes* de transcrever a base). Quando o lead é mantido, as notas do lead fora das janelas
ativas voltam para a base em vez de sumir. **[esperado]** ganho de recall nas músicas de uma
guitarra, contagem inalterada. Medir com a conservação de P0.1.

**P0.3 Faixas como partição das notas, não como transcrições de stems.** Transcrever o stem de
guitarra inteiro uma vez ("notas mestras", o melhor recall que temos) e *atribuir* cada nota a
uma parte usando os stems (lead, base, regiões de pan) só como evidência: a razão de energia de
cada stem nos harmônicos da nota, na janela da nota. Uma suavização temporal (HMM/Viterbi:
quem tocou a nota anterior provavelmente toca a próxima; o lead é quase monofônico; a base
acorda) decide trechos, não a música inteira. Propriedades: nenhuma nota perdida, nenhuma
duplicada, e uma faixa solo pode existir só nos compassos do solo. As notas atribuídas ao lead
em trechos em que o lead nunca toca junto com a base (alternância de um guitarrista só) voltam
para a base. Custo de inferência menor que hoje (uma transcrição de guitarra em vez de duas).
Os pesos do HMM se ajustam na metade de treino do MoisesDB, onde a parte de cada nota é
conhecida pelas guitarras isoladas.

**P0.4 Rede de segurança na interface.** No card de Tracks: "Mesclar com…" e "Dividir aqui".
Com P0.3 as faixas são uma partição das notas, então mesclar/dividir é exato e reversível. Não
resolve o problema, mas torna o erro residual barato para o usuário.

### P1. Contador/diarizador de guitarras treinado (semanas). A aposta principal

O roadmap já chegou à conclusão de que "contar guitarras precisa de um modelo treinado". A
proposta é tratar como **diarização**: para cada quadro, quais "tocadores" estão ativos, com o
número de tocadores estimado (como EEND-EDA faz com falantes), e, para cada nota, a qual
tocador ela pertence (como o clustering de notas de Tanaka / Li & Zhu, mas com a contagem
estimada em vez de dada).

**Dados (a parte que faz a diferença):**
1. **Contrafactuais do MoisesDB por *track dropout*.** Da mesma música, remixar com 1, 2 ou 3
   das suas faixas de guitarra (mais bateria/baixo/voz/teclas originais). A versão com uma
   guitarra tem os *fills* reais de um guitarrista só, no mesmo contexto musical da versão com
   duas. É exatamente o caso que nenhuma feature manual separou (AUC 0,61). Partes dobradas
   contam como uma (F1 ≥ 0,5, como hoje). Separar pelas mesmas metades treino/teste já usadas.
2. **Renders de tabs com várias guitarras.** Tabs GP com 2-3 faixas de guitarra (as do usuário;
   DadaGP se o pedido for aceito), cada faixa por um preset de fábrica ou NAM sorteado
   (`render_tones`, `backend::offline::render`), com pan, dobra (duas tomadas levemente
   defasadas da mesma parte = uma parte) e delay, somadas a bateria/baixo/voz do MUSDB18.
   Rótulo perfeito por nota e de graça; cobre o caso "duas rítmicas no centro" que o MoisesDB
   quase não tem.
3. GuitarSet comp + solo e EGDB/Guitar-TECHS por presets, como já fazem `eval_guitar_pairs` e
   `render_tones`.

**Modelo:** pequeno, sobre features congeladas (stem estéreo do SW, stems lead/base, posteriors
do CRNN). Duas cabeças: (a) atividade por quadro de até 4 tocadores + probabilidade de existência
de cada um (contagem); (b) embedding por nota treinado com perda de clustering (deep clustering
ou contrastiva), atribuído aos atratores. A cabeça (b) alimenta diretamente a partição de P0.3.

**Metas:** contagem certa 57% → > 75%; faixa solo falsa em músicas de uma guitarra 54% → < 15%;
completude e pureza (P0.1) sem piorar F1 por guitarra. O mesmo modelo com outra cabeça serve
para voz principal/backing (o MoisesDB tem os rótulos).

**Risco:** o MoisesDB é pequeno (222 músicas com guitarra); por isso os renders (2). Se o
contador for bom mas a atribuição por nota não, ainda vale como substituto dos limiares de
`MIN_LEAD_*` e `MIN_BACKING_SHARE`.

### P2. Fine-tune do separador orientado à transcrição (semanas a meses)

O que a separação ainda custa: 0,13 F50 (0,17 em distorção). Nenhum download resolve; precisa
treinar.
- **Perda orientada à tarefa:** fine-tune do SW em MSST com perda de sinal + λ × distância entre
  as posteriors do CRNN congelado no stem separado e nas guitarras isoladas. Otimiza o que
  importa (onsets e pitches) em vez do SDR. Mirar guitarra distorcida.
- **Saídas hierárquicas** (Manilow 2020): guitarra → {base, lead} no mesmo modelo, em vez de
  cascata + subtração, o que elimina a soma de artefatos dos dois estágios.
- **Dados:** metade de treino do MoisesDB (respeitar `test_songs.txt`), misturas sintéticas de
  renders (P1.2), e opcionalmente pré-treino MixIT em áudio sem rótulo (Saijo & Bando 2025).
- **Licença:** o checkpoint SW não tem licença declarada e o MoisesDB é não comercial: o
  resultado é só para uso local, como os modelos atuais.

### P3. Separação iterativa informada pela transcrição e pelo timbre (pesquisa, a aposta "além do estado da arte")

O resultado mais revelador da literatura para nós é o do GuitarDuets: notas verdadeiras ajudam
muito o separador, notas preditas quase nada. SCISSOR e Tunturi et al. mostram que usar a
partitura como *consulta* (e não concatenada ao espectrograma) é o que generaliza e tolera notas
erradas. O app tem algo que nenhum desses trabalhos tem: **um sintetizador de guitarra e uma
cadeia de amp ajustável à música** (`tone::estimate`, pluck + presets + IR de casamento).

Laço proposto:
1. Separar (SW) → transcrever → particionar notas em partes (P0.3/P1).
2. Estimar o timbre de cada parte (já existe, `Stage::Tone`).
3. Renderizar cada parte com o pluck + a cadeia estimada: um "áudio de partitura" com pitch,
   tempo *e* timbre da parte.
4. Separador condicionado (consulta por quadro, à la SCISSOR, com o render como consulta em vez
   do piano roll) extrai cada parte do stem de guitarra.
5. Re-transcrever cada parte; notas que o render não explica ou que sobram no resíduo voltam ao
   passo 3. Duas ou três iterações.

Por que pode passar do estado da arte: o condicionamento carrega timbre e não só notas, então
distingue duas guitarras na mesma região de pitch (o caso em que GuitarDuets falha), e é robusto
a notas erradas porque a consulta é um sinal, não uma máscara binária. Variante de adaptação por
música: gerar misturas sintéticas "parecidas com esta música" (as partes transcritas, os timbres
estimados, rearranjados) e ajustar a cabeça de atribuição por alguns minutos na GPU antes da
passada final.

**Risco alto:** custo (várias passadas por música), e o render precisa estar perto o bastante do
real; o benchmark do timbre (`tone/eval.rs`) mede isso. Fazer depois de P1, que fornece a
partição inicial.

### Experimentos baratos que valem um dia cada

- **SAM Audio com prompt de intervalo:** o usuário marca um trecho onde só o solo toca (ou o app
  usa a atividade do lead) + texto "electric guitar solo". Medir com F50 de notas, não SDR. Já
  estava listado no roadmap como não rodado.
- **MuS3D** quando o código sair: avaliar só a etapa de *descoberta* (as classes de fontes
  ativas) para decidir quais stems "outros" viram faixa, no lugar de `MIN_ENERGY_SHARE`.
- **Condicionamento espacial (SpaIn-Net)** só como feature do contador de P1, não como
  separador: o pan split falhou como regra, mas a posição é informação útil para um modelo
  treinado.

## 4. Protocolo de medição

- Conjunto: as 222 janelas do MoisesDB (contagem, pureza, completude, conservação), metades
  pares/ímpares como hoje para escolher limiares; as 55 de teste (`test_songs.txt`) para os
  separadores; as 45 músicas com tab alinhada (`~/gva_real`) para o efeito final na tab.
- Para cada proposta, uma linha na tabela de "How many guitars": contagem por número de partes
  (1/2/3), F1 por guitarra, pureza, completude, conservação, faixas falsas de voz.
- Critério de adoção: não piorar o F50 das músicas de uma guitarra nem a contagem nas de duas.

## 5. Ordem sugerida

1. P0.1 + P0.2 (métricas e correção da perda de notas): medem e já melhoram o "cortado".
2. P0.3 (partição de notas com HMM): muda a arquitetura para "notas mestras + atribuição", que é
   onde P1 e P3 se encaixam.
3. P1 dados (track dropout no MoisesDB, renders multi-guitarra) nos Sparks; depois o modelo.
4. Os experimentos baratos (SAM Audio) em paralelo, quando houver GPU livre.
5. P2 e P3 conforme o que P1 mostrar sobre onde ficou o erro.

## 6. "Passar do estado da arte": o que isso significaria aqui

Não há benchmark publicado para "número de partes de guitarra + atribuição de notas em
mixagens de rock/pop". Definir um (MoisesDB com contagem, pureza, completude e F50 por guitarra;
protocolo e scripts reprodutíveis) e ser o melhor nele é uma contribuição concreta e publicável.
Para separação pura (SDR de guitarra), o caminho é P2, mas o ganho esperado em tab é menor que o
de P0/P1.

## Fontes

- SAM Audio: [artigo](https://arxiv.org/abs/2512.18099v1), [código](https://github.com/facebookresearch/sam-audio), [página](https://ai.meta.com/samaudio/)
- Banquet: [arXiv 2406.18747](https://www.alphaxiv.org/abs/2406.18747), [código](https://github.com/kwatcharasupat/query-bandit); consulta por região: [arXiv 2501.16171](https://arxiv.org/abs/2501.16171)
- MuS3D, Stem Discovery: [arXiv 2609.30912](https://arxiv.org/abs/2609.30912)
- GuitarDuets: [arXiv 2507.01172](https://arxiv.org/abs/2507.01172); SpaIn-Net: [arXiv 2202.07523](https://arxiv.org/abs/2202.07523)
- Partitura: [Tunturi et al., arXiv 2503.07352](https://arxiv.org/abs/2503.07352); [SCISSOR, arXiv 2609.33265](https://arxiv.org/abs/2609.33265); [NoteSep, arXiv 2609.29071](https://arxiv.org/abs/2609.29071); [Transcription Is All You Need, arXiv 2010.11904](https://arxiv.org/abs/2010.11904); [Bespoke networks, arXiv 2009.13729](https://arxiv.org/abs/2009.13729)
- Atribuição de notas: [Tanaka et al., ISMIR 2020](https://program.ismir2020.net/static/final_papers/6.pdf); [Li & Zhu, arXiv 2509.12712](https://arxiv.org/abs/2509.12712); [Lordelo et al., arXiv 2107.13617](https://arxiv.org/abs/2107.13617)
- Número desconhecido de fontes: [Nachmani et al., arXiv 2003.01531](https://arxiv.org/abs/2003.01531)
- Hierárquica: [Manilow et al. 2020 (MERL)](https://merl.com/publications/TR2020-136); MoisesDB: [arXiv 2307.15913](https://arxiv.org/abs/2307.15913)
- MixIT: [Wisdom et al., arXiv 2006.12701](https://arxiv.org/abs/2006.12701); [Saijo & Bando, arXiv 2505.07631](https://arxiv.org/abs/2505.07631)
- Generativos: [GuideSep, arXiv 2507.01339](https://arxiv.org/abs/2507.01339); [FLOMSS, arXiv 2610.17821](https://arxiv.org/abs/2610.17821); [MSDM, arXiv 2302.02257](https://arxiv.org/abs/2302.02257)
- MSR Challenge: [arXiv 2601.04343](https://arxiv.org/abs/2601.04343)

Citados de memória, sem conferir nesta pesquisa: Multi-decoder DPRNN (Zhu et al. 2021),
Kinoshita et al. 2018, Takahashi et al. 2019, EEND-EDA (Horiguchi et al. 2020). Conferir antes de
citar num artigo.
