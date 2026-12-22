> Statut : acceptée. Le second bundle natif décrit dans « Limites » est retiré : `agy` est livré dans l'unique bundle d'outils natif (1,5 Gio extraits, 768 Mio téléchargés), sous le protocole d'hôte natif 3. Un superviseur antérieur ne peut plus installer de version et la node le signale ; relancer sa commande d'installation le met à jour ([NATIVE-NODES](../NATIVE-NODES.md#updates-and-removal)).

# Antigravity par la CLI `agy`, bornée par des hooks de Cairn

Date : 2026-11-22.

## Constat

Google publie la CLI Antigravity (`agy`) sans paquet npm : un installeur lit un
manifeste par plateforme (`version`, `url`, `sha512`) sur le service de mise à jour
de Google. Elle offre un mode sans terminal (`-p`) en NDJSON (`--input-format
stream-json --output-format stream-json`), la reprise par `--conversation <id>`,
des réglages par session (`--settings`), un serveur ACP et un sandbox de terminal.
Les mesures suivantes ont été faites sur 1.5.14 avec un faux serveur Gemini local
(`GOOGLE_GEMINI_BASE_URL`) et une clé synthétique, sans compte :

- Tout l'état natif (conversations, réglages, MCP, hooks, jetons sans D-Bus) suit
  `HOME`, sous `~/.gemini`. Aucune variable ne déplace ce répertoire seul.
- Un processus `stream-json` enchaîne les messages : un message envoyé pendant un
  tour attend la fin du tour et produit son propre `result`. `--model <id>
  --effort <niveau>` choisit le modèle ; un niveau inconnu échoue sans repli.
- `--mode plan` avec `--sandbox` et `--dangerously-skip-permissions` laisse le
  shell et `write_file` écrire dans l'espace de travail ; le sandbox refuse
  seulement l'accès direct par IP. La règle `deny` `command` n'a aucun effet,
  `command(*)` refuse le shell. Les règles `deny` s'appliquent même en
  `always-proceed` ; une règle `ask` n'arrête rien dans ce mode : l'outil s'exécute.
- Les commandes passent par bash, chacune dans sa propre session. Interrompu (y
  compris par SIGTERM), `agy` les laisse tourner.
- `agy` reprend une conversation à partir de sa seule base
  (`conversations/<id>.db`) dans un HOME neuf, y compris quand ce dossier est un lien
  symbolique, et ne charge pas `~/.agents`. Il
  charge en revanche des plugins et réglages de son état, qu'un tour précédent peut
  modifier.
- `agy` charge `.agents/hooks.json` et `.agents/mcp_config.json` du répertoire de
  travail ou de la racine git. Les commandes de ces hooks s'exécutent même quand le
  hook de Cairn refuse l'outil ; `trustedWorkspaces` n'y change rien et aucun réglage
  ne les désactive.
- Un hook `PreToolUse` reçoit le nom et les arguments de chaque outil, y compris
  `call_mcp_tool` (`ServerName`, `ToolName`). Un hook qui échoue, dépasse son délai
  ou répond un JSON invalide refuse l'outil.
- Les conditions d'utilisation (§6) et la FAQ, révisées après la première version
  de cette ADR, autorisent un harnais tiers à piloter le harnais Antigravity non
  modifié, en mode headless ou par ACP, y compris comme outil ou sous-agent. Elles
  interdisent toujours d'utiliser directement les jetons OAuth dans un logiciel
  tiers, de relayer le modèle brut et de mettre en commun ou partager les droits
  d'un compte entre plusieurs personnes. Une violation suspend l'accès à
  Antigravity seulement.

## Décision

Antigravity utilise ACP v1 à partir d'`agy` 1.5.21. Le client Cairn négocie
les capacités, ouvre ou reprend une session et associe chaque réponse à sa
requête JSON-RPC. L'adaptateur Antigravity configure le processus, le modèle et
les comptes, puis traduit les événements ACP vers les événements de Cairn.
`stream-json` reste utilisé sur les nœuds plus anciens et pour les agents
qui configurent le sandbox natif de terminal (`enableTerminalSandbox`), non
qualifié en ACP. Les règles `deny` d'un agent passent par ACP à partir de 1.6.2 :
avant, le worker ACP n'appliquait pas toujours les règles de ses réglages sur
disque, et ces agents restent en `stream-json`. La qualification native vérifie
sur 1.6.2 qu'une commande et une écriture refusées par ces règles ne s'exécutent
pas dans un tour ordinaire que le hook de Cairn autorise.
Lors d'une reprise explicite, le reçu permet de conserver `stream-json` pour
un tour interrompu même après une mise à jour d'`agy`, y compris pour un agent
dont les règles `deny` passent désormais par ACP.

**Sous-agents.** ACP n'identifie pas les sessions enfants : il ne transmet que
l'appel du parent. Un appel `invoke_subagent` (un `Role` et un `Prompt`, ou le lot
`Subagents` d'avant 1.5) ou `swarm` avec l'action `add` devient un élément
`subagent` portant le rôle et la consigne, au lieu d'un outil générique. Sans
champ `name`, Cairn lit ces deux outils dans le titre ACP (`Run <outil>`,
`Running <outil>`, `Run <outil>?`) ; les autres outils sans nom gardent leur titre.
L'appel se termine quand l'enfant démarre. À partir de 1.6.2, ACP garde le tour
ouvert tant que les enfants d'`invoke_subagent` travaillent : sa fin réussie les
termine. Avant, en `stream-json` ou pour les workers d'un `swarm`, qui peuvent
survivre au tour, le sous-agent reste en cours et la fin du tour l'affiche
arrêté. Un échec de l'appel donne un sous-agent en échec avec le message
d'`agy`, une annulation un sous-agent arrêté. Les étapes internes des
enfants ne sont pas affichées : elles ne vivent que dans l'état natif non
documenté d'`agy` (`brain/<conversation>/.system_generated/logs/transcript.jsonl`).

Chaque exécution réutilise un processus natif. Cairn envoie les messages ACP
dans l'ordre, un à la fois, car les fragments de réponse identifient la session
sans identifier la requête. Le reçu durable restitue un tour terminé sans
nouvelle requête au modèle. Si un envoi ACP a été enregistré avant une
interruption et que son résultat reste inconnu, Cairn demande un nouveau
message. Reprendre autorise un seul nouvel essai du message initial après
un refus confirmé avant le début du travail. Après une réponse partielle,
une action d'outil ou le refus d'une notification interne, Reprendre repart
de la session sauvegardée. Après un arrêt, l'action reprend dans cette session
à partir de son historique lorsque Cairn a reçu l'accusé du message initial.
L'arrêt attend brièvement la réponse d'annulation d'ACP avant de fermer `agy`.
Le relais continue de lire les mises à jour du même tour pendant l'arrêt.
Sur les nœuds natifs et les VM, le contrôleur demande d'abord l'annulation
du tour Antigravity actif et attend jusqu'à 1,5 s que ses dernières lignes
arrivent dans le journal. Le superviseur donne brièvement au wrapper Cairn
le temps de transmettre l'annulation à `agy` avant de signaler ses descendants.
La fermeture forcée de l'environnement reste la dernière étape.
Le client clôt les outils encore en cours lorsque le tour se termine ou que
le canal se ferme. L'activité indique que leur résultat reste non confirmé et
conserve celui des outils déjà terminés.
Si le canal se ferme ou renvoie une trame invalide, Cairn conserve le texte
partiel déjà reçu dans la conversation et affiche l'échec du tour.
Le manager retire l'action Reprendre lorsque l'admission de la tentative
courante reste incertaine, y compris si l'arrêt interrompt l'observation du relais.
Un message initial ou de pilotage envoyé sans accusé exige un nouveau message.
Un arrêt avant le premier envoi conserve la preuve que le message est encore
disponible, même lorsque `agy` ouvrait la première session.
Après l'action Reprendre, un reçu de préparation permet de conserver le texte et
les pièces jointes d'origine.
Cairn prépare le message et valide sa taille avant d'enregistrer un envoi possible.
Le manager conserve l'autorisation donnée par Reprendre pendant la préparation
de l'exécution et la lie à une seule tentative au démarrage. La reprise automatique
d'un tour envoyé exige une autorisation du manager. Sans session enregistrée,
le manager peut autoriser le premier envoi avec un checkpoint attestant que
ce message n'a jamais démarré. La reprise conserve le chemin
`stream-json` quand les réglages natifs figés du tour et la version d'`agy` l'imposent.
L'annulation et la fin de
l'exécution arrêtent l'arbre de processus d'`agy`, y compris les groupes de ses
commandes. Les deux modes rouvrent le
même identifiant de conversation dans le même répertoire de travail.

L'état natif vit dans le HOME privé du run (`home/.antigravity`), passé comme
`HOME` au seul processus `agy` : les autres outils gardent le HOME du shell. Cairn
réécrit le `settings.json` privé pour ACP. En `stream-json`, Cairn réinitialise
ce fichier et passe les réglages par `--settings` (`modelProvider`, règles
`deny`). `AGY_CLI_DISABLE_AUTO_UPDATE` empêche les mises à jour. ACP démarre
avec `--process-per-session` et `--disable-telemetry`. Cairn écrit la configuration
MCP dans `~/.gemini/config/mcp_config.json` et ses hooks dans
`~/.gemini/config/hooks.json`. Le fichier MCP conserve les listes d'outils
autorisés et les autorisations de l'exécution, dont les questionnaires et la
publication d'artefacts. Les réglages du projet (`.agents/`) restent ceux du dépôt.

**Pièces jointes.** Chaque fichier garde sa référence locale. ACP reçoit aussi
les images si le serveur annonce `image`. Depuis 1.5.27, `audio` signale la prise
en charge des blocs audio et, avec `embeddedContext`, des ressources binaires
vidéo et PDF. Le type des fichiers ordinaires, stockés comme
`application/octet-stream`, vient des signatures reconnues par Cairn (WAV, MP3,
Ogg, FLAC, M4A, MP4, WebM, PDF). Une ressource porte un URI `urn:uuid:` et
ses octets en base64. Le worker exige un identifiant valide, un fichier
ordinaire sans lien symbolique final, une empreinte SHA-256 conforme et un
budget commun de 10 Mio avant encodage. En dehors de ces limites, pour un
format inconnu ou en `stream-json`, seule la référence est transmise.
La reconnaissance des en-têtes ne valide pas les codecs. Un média endommagé
peut faire refuser le prompt entier par `agy` (erreur ACP -32602).
Avec 1.6.0, le serveur Gemini local a reçu les octets exacts des fixtures PNG,
WAV, MP4 et PDF. Le modèle de génération du titre reçoit un sous-ensemble.

Pour les outils natifs de fichiers, l'activité Cairn conserve les chemins,
le statut et le type de modification. Le contenu reste dans la session native.

**Le hook de Cairn est la frontière.** Il est le binaire Cairn lui-même
(`cairn antigravity-hook`), qui lit sa politique dans un fichier du HOME privé :

- tour ordinaire : tout est permis sauf l'outil natif `ask_question`, remplacé par
  le questionnaire commun ([ADR-0074](0074-common-agent-question-tool.md)), et les
  outils MCP hors des listes autorisées de Cairn ;
- tour de plan : liste blanche en lecture seule (lecture de fichiers, listes,
  recherches, outils Cairn déjà restreints par l'autorisation du tour). Le shell,
  les écritures, les sous-agents, la planification, les workflows et tout outil
  inconnu sont refusés. Les règles `deny` (`command(*)`, `write_file(*)`, URL)
  doublent le hook. Contrairement à Claude Code et Codex, **un tour de plan
  Antigravity n'a pas de shell** : `agy` n'a aucun sandbox en lecture seule ;
- question à côté : tout outil est refusé.

Un tour de plan active le mode natif `plan` pour guider le modèle. Le hook
impose la lecture seule aux outils natifs, et le serveur MCP de Cairn applique
les droits du tour à ses propres outils. Un tour de plan tourne dans un HOME neuf : rien de ce qu'un tour YOLO a écrit dans
l'état natif (plugins, réglages) ne s'y applique. Seul son dossier
`conversations` est un lien vers celui de l'état natif, où `agy` reprend et
enregistre directement la conversation : rien n'est recopié, et un tour de plan
arrêté ne perd rien. Un HOME de tour de plan qui ne peut pas être effacé fait
échouer le tour. Le tour de plan est aussi refusé quand ce dossier, ou ce qu'il
contient (base, journal, WAL), est un lien symbolique, un lien physique ou un
fichier spécial : SQLite écrirait à travers, hors de l'état natif. Un tour de plan ou une question à côté est refusé, avec le chemin en cause, quand
le répertoire de travail ou l'un de ses parents contient `.agents/hooks.json` ou
`.agents/mcp_config.json` : ces commandes du dépôt ne peuvent pas être bornées.

**Questions à côté.** `agy` 1.6.0 annonce `sessionCapabilities.fork` et crée
une seconde base persistante dès `session/fork`. Cairn réserve donc cette
opération à un autre processus, dans un HOME temporaire avec son propre
répertoire de travail. Seule la base de la conversation est copiée par
`VACUUM INTO`, après le même contrôle des liens que pour un plan. Le processus
reçoit les identifiants courants du courtier, une configuration MCP vide et le
hook qui refuse tous les outils. Il démarre sans approbation automatique.
L'adaptateur exige un nouvel identifiant de session. Si la capacité manque ou
si la méthode est inconnue (-32601), ACP reprend la copie privée. Les autres
erreurs interrompent la question. En `stream-json`, le processus reprend la
copie par `--conversation <id>`. Le HOME entier disparaît à la fin de la
question, y compris en cas d'annulation. Le tour principal ne reçoit rien.
La réponse voit les étapes déjà enregistrées.

**Compaction.** `agy conversations compact` déduplique les métadonnées sur
disque et garde une sauvegarde dans `conversations_precompact`. Sur 1.6.0,
la commande retourne aussi zéro quand elle ignore une session modifiée depuis
moins de dix minutes ou sans espace à récupérer. Elle ne réduit pas le
contexte envoyé au modèle. Pour cette action, Cairn reprend la session au
repos dans un HOME propre lié aux conversations, sans MCP et avec tous les
outils refusés. Il attend que la session ACP annonce `compact` puis envoie
`/compact` seul. Un message ordinaire commençant par une barre oblique reste
du texte. L'action ne livre aucun message et ne lit pas la file. Elle échoue
si la session manque, si les restrictions exigent `stream-json`, si la commande
manque ou si la CLI ne confirme pas le résumé. L'interface propose l'action
d'après les seuls réglages figés (le bac à sable) : elle ne connaît pas la
version d'`agy` du nœud. Une conversation avec des règles de refus que reprend
un `agy` antérieur à 1.6.2 voit donc l'action refusée au lancement. Sur 1.6.0, une réussite produit
`end_turn` avec des jetons de sortie, sans texte de réponse ni diagnostic
d'échec. Un refus du modèle peut aussi produire `end_turn` avec un avertissement
et sans jetons. Le test natif vérifie la présence de `<CONTEXT_SUMMARY>` à
la reprise. Ce résumé inclut les requêtes récentes et la commande native.
L'historique visible et la dernière réponse de Cairn restent inchangés.

**Comptes.** Un compte Antigravity est l'un de :

- une clé API Gemini (`GEMINI_API_KEY`, `modelProvider: gemini`) ;
- des identifiants Google Cloud (fichier JSON de compte de service ou
  `authorized_user`, projet et région), installés comme fichier privé désigné par
  `GOOGLE_APPLICATION_CREDENTIALS` avec `AGY_ADC_AUTH=true` ;
- un compte Google connecté par `agy acp --login` : Cairn affiche le lien de Google
  et transmet le code collé, comme pour Claude Code. Cairn conserve et transmet le
  jeton, mais seul `agy`, exécuté sans modification, s'en sert auprès de Google :
  Cairn n'appelle pas lui-même les API de Google avec ce jeton.
  Le web et Android rappellent, sans étape de confirmation, que le compte doit
  rester personnel : les conditions interdisent d'en partager l'accès.

Les secrets restent dans le coffre chiffré et ne passent que par le courtier
existant du run. Les identifiants Google Cloud sont fournis tels quels au run : un
fichier `authorized_user` contient donc son refresh token, choisi par l'utilisateur.
Le manager liste les modèles dans un répertoire privé temporaire, supprimé ensuite. Sur le nœud d'exécution, le fichier d'identifiants Google Cloud et le jeton d'accès sont supprimés à la fin de chaque lancement, annulation comprise, avec les fichiers
temporaires d'une écriture interrompue : le HOME du run peut être un disque durable de node native ou de microVM. Mesuré avec un compte de test : sans D-Bus, `agy` écrit le jeton
OAuth (format `oauth2.Token` : `access_token`, `refresh_token`, `expiry`) dans
`~/.gemini/antigravity-cli/antigravity-oauth-token`, et fonctionne avec le seul jeton
d'accès. **Le refresh token reste sur le manager** : un run reçoit un fichier sans
lui. Pour renouveler le jeton d'accès, le manager écrit le jeton complet, marqué
expiré, dans un répertoire privé temporaire et y lance `agy models` ; `agy` le
rafraîchit lui-même, et Cairn n'embarque jamais le secret client OAuth de la CLI.
Un processus `agy` ne relit pas son fichier : quand son jeton expire pendant un tour,
l'étape échoue (`token expired and refresh token is not set`). L'adaptateur obtient
alors un nouveau jeton du courtier et relance la même conversation avec une consigne
de reprise, au plus 48 fois par tour. En ACP, cette consigne repart de l'historique
de la session pour un message déjà reçu. Si l'expiration survient avant l'accusé
du message, l'utilisateur envoie un nouveau message.

Le propriétaire peut lire les quotas d'un compte Google actif avec le bouton de
vérification dans Connexions. Le manager utilise `agy usage --json` depuis la version 1.5.22
et `agy -p /usage --output-format json` sur les versions antérieures,
dans un HOME temporaire privé avec le seul jeton d'accès. La requête ne dépend
pas de la durée du relevé et l'actualisation habituelle de Connexions affiche
les résultats, gardés en mémoire jusqu'au redémarrage du manager ou à une
reconnexion. Les outils exposent le dernier relevé aux agents autorisés et la
vérification reste une action du propriétaire. Une clé API Gemini et un projet
Google Cloud gardent leurs tableaux de bord Google.

La qualification de 1.6.0 utilise un compte synthétique et un serveur HTTPS
local sans relais externe. Le JSON conserve `command.data.groups`. Seules
les fenêtres avec une fraction connue entre zéro et un sont représentables.
Les soldes en nombre d'unités et les groupes purement informatifs sont omis.
Sans fenêtre valide, ou avec un manager dont la CLI ignore `usage`, le relevé
est indisponible et le dernier échantillon reste visible en cas d'échec.

Le relevé indique les groupes de modèles, le quota restant et l'heure de
réinitialisation quand elle est connue. La CLI peut signaler un horaire fictif
pour les fenêtres encore inutilisées. Le relevé omet ces horaires et marque les
fenêtres dans le champ informatif `antigravityQuota`. Ce champ garde les groupes
distincts de l'usage qui gouverne l'admission. Une erreur de quota confirmée
déclenche l'épuisement partagé. Le compte redevient éligible après le délai
d'admission existant de cinq minutes. Le tour conserve le reset communiqué par
le fournisseur lorsqu'il est disponible. La reprise du tour après un refus de
quota demande une action explicite. Une violation structurée du quota quotidien
Gemini API constitue aussi un refus de quota confirmé.

Pour un refus temporaire de capacité ou une limite de débit, Cairn conserve les
champs de diagnostic validés d'`AGY_ERROR`. Si ACP remonte l'erreur dans un
fragment de réponse, Cairn vérifie que le même diagnostic est arrivé sur le
canal d'erreur du processus `agy` pendant le prompt. Il redirige les
diagnostics natifs vers ce canal avec `--log-file /dev/stderr`. La confirmation
d'un refus ou de l'épuisement du compte exige ce diagnostic natif. Un diagnostic
structuré endommagé empêche une relance automatique. Un avertissement corroboré
par un diagnostic tronqué signale l'échec du tour et exige un nouveau message.
Cairn suit la reprise bornée d'un tour
confirmé en échec. Une relance automatique attend au moins le délai fournisseur
et la fin de l'exécution précédente. Seul un refus confirmé avant une réponse
ou un appel d'outil permet une reprise automatique. Un tour où un message de
suivi a été transmis au moteur natif demande un nouveau message. Le manager consomme
l'autorisation de relance avant de démarrer le processus. Si le résultat de
cette relance ou la session ne peut pas être confirmé, un nouveau message est
nécessaire pour continuer avec les fichiers conservés.
Les refus 429 sans motif précis peuvent être repris manuellement si la session
a été enregistrée, ou transférés vers un autre moteur.

**Catalogue.** `agy models` liste des identifiants qui incluent le niveau
(`gemini-4-neon-high`). Cairn les regroupe en un modèle et ses niveaux de
raisonnement. Au lancement, Cairn résout le modèle et le niveau choisis dans le
catalogue du type de compte loué et passe l'identifiant natif à ACP ou à
`--model`. Si la session ACP ne propose pas le modèle demandé, Cairn signale
le refus avant d'envoyer le message. Le catalogue dépend du type de compte ; un agent
sans modèle prend le premier modèle du type de compte loué. Quand la liste d'un
type de compte échoue, le catalogue n'est gardé que 30 secondes, et le lancement
liste à nouveau un type absent au lieu de refuser le compte.

**Accès.** Comme OpenCode, Antigravity exige l'accès YOLO : son sandbox ne
correspond ni à la lecture seule ni à l'écriture dans l'espace de travail de Cairn.

**Version.** Chaque build résout la version courante du manifeste officiel
`linux_amd64` (l'image est x86_64 uniquement), vérifie son SHA-512 et installe exactement cette
version ; `AGY_CLI_DISABLE_AUTO_UPDATE=true` empêche toute mise à jour. La
qualification CI exécute le binaire résolu contre un faux serveur Gemini.

## Limites

- Le binaire (environ 260 Mo) ne tient pas dans le budget de 1 Gio du bundle
  d'outils des nodes natives, imposé par les superviseurs déjà installés. Il est
  livré dans un second bundle natif qui ne contient que `agy`, avec son propre
  budget ; un superviseur antérieur ne le connaît pas et ses nodes refusent
  Antigravity.
- Le format du fichier de jetons n'est pas documenté par Google. Il a été mesuré sur
  1.5.14 avec un compte de test ; la fixture de Cairn le reproduit. La qualification CI
  ne peut pas le vérifier sans compte Google : une nouvelle version d'`agy` qui le
  changerait ferait échouer les comptes Google (« Reconnect »), pas les autres.
- Cairn voit les commandes d'`agy` en parcourant ses descendants toutes les 250 ms
  et à l'arrêt. Une commande détachée (`nohup … &`) dont le shell se termine avant
  d'être vu quitte cet arbre : comme pour les autres moteurs, seul le nettoyage de
  l'environnement l'arrête (le subreaper de chaque tour en microVM).
- Pas de réglage de vitesse ni de mesure de remplissage du contexte.
