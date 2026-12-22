# Navigateur Patchright fourni par Cairn et profils persistants chiffrés

Date : 2026-12-22.

Cette décision complète [ADR-0051](0051-agent-centric-permissions.md),
[ADR-0059](0059-delegated-tasks.md),
[ADR-0064](0064-opt-in-installation-tools-for-agents.md),
[ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md) et
[ADR-0080](0080-plan-turns.md).

## Constat

Un agent autorisé qui doit consulter un portail web (comptabilité, impôts, messagerie,
tableau de bord) ne dispose d’aucun navigateur géré par Cairn. Dans une VM Firecracker
comme sur une node native, il doit installer lui-même un navigateur ou Playwright, et
chaque nouvelle conversation — notamment chaque déclenchement d’une programmation
([ADR-0094](0094-programmations-as-clock-hook-rules.md)) — repart d’un environnement
neuf sans session conservée. Les sites protégés par détection d’automatisation bloquent
en outre Playwright standard, et manipuler des mots de passe dans le shell ou les prompts
expose des secrets dans l’historique.

## Décision

### Capacité d’agent et serveur MCP `cairn_browser`

L’accès navigateur est un droit booléen `access.browser` sur la politique d’accès d’un
agent (`AccessPolicy`), à `false` par défaut pour tous les agents, y compris Main. Il
suit les mêmes règles que `access.installation` et `access.delegation` :

- Seul le propriétaire l’active depuis le web ou Android, avec revue de l’audience et
  des règles concernées avant l’enregistrement ([ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md)).
- Le MCP public et `cairn_installation` peuvent lire `access.browser` et le désactiver,
  jamais l’activer.
- Les tâches déléguées vérifient `covers(current, granted)` : une tâche déléguée ne
  reçoit pas le navigateur si son agent demandeur ne l’a pas, et le retrait du droit
  invalide immédiatement les accès de l’exécution en cours.
- Les conversations lancées par une règle de hook ou une programmation héritent du droit
  quand l’agent d’exécution l’a.
- Les tours de plan ([ADR-0080](0080-plan-turns.md)) n’exposent jamais `cairn_browser`
  et refusent les accès au profil navigateur.

Lorsque `access.browser` vaut `true` hors tour de plan, Cairn injecte automatiquement le
serveur MCP stdio `cairn_browser` dans la configuration MCP de tous les agents de code
(Codex, Claude Code, OpenCode, Antigravity), lancé dans l’environnement de la
conversation via `cairn browser-mcp`. Le navigateur Chromium s’exécute ainsi dans la VM
Firecracker ou l’enclave native de la conversation — jamais sur le processus manager —
et utilise le canal local authentifié de l’exécution (`CAIRN_MCP_ORIGIN` +
`CAIRN_MCP_RUN_TOKEN`, relayé par vsock en VM et par socket local sur node native).

### Disponibilité et versions figées

Patchright (fork de Playwright dédié à Chromium) et son binaire Chromium sont figés et
qualifiés comme les autres outils décrits dans [CLI-UPDATES.md](../CLI-UPDATES.md) :

- `scripts/release/cli-updates.mjs build-versions` résout la version exacte de
  `patchright` sur npm (`PATCHRIGHT_VERSION`), exposée dans l’image comme
  `APP_PATCHRIGHT_VERSION`, publiée dans `/health` (`tools.patchright`) et enregistrée
  dans les preuves de release (`image.json`).
- Le `Dockerfile` installe `patchright@${PATCHRIGHT_VERSION}`, le serveur MCP
  (`deploy/browser/`) et Chromium (`patchright install chromium`) dans `/opt/cairn-browser`
  au stade `runtime`, hérité par le disque racine Firecracker (`guest`) et l’image finale.
  Aucune exécution ne télécharge Chromium à la volée.
- Pour les nodes natives, un second bundle adressé par contenu
  `/opt/cairn-native-browser.zip` est construit dans l’image et servi sur
  `/internal/nodes/native-browser` (protocole superviseur natif v4). Il reste distinct de
  `/opt/cairn-native-tools.zip` afin de préserver son budget de 1,5 Gio et de permettre aux
  nodes natives de réutiliser le cache Chromium d’une release à l’autre quand Patchright
  n’a pas changé. Le superviseur (`native-host.py`) vérifie son empreinte SHA-256 et son
  inventaire, et `systemd.rs` le monte en lecture seule dans `/opt/cairn-browser`.

### Profils persistants chiffrés

Chaque agent dispose d’au plus un profil navigateur persistant, partagé par ses
conversations (manuelles ou déclenchées par une règle), selon le principe où l’agent
porte un rôle ([ADR-0051](0051-agent-centric-permissions.md),
[ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md)) :

- Le manager conserve l’archive compressée (`CAIRNBP1` + gzip, bornée à 64 Mio compressés)
  chiffrée au repos par `Vault` (AES-256-GCM avec données associées liées à
  `browser-profile:<agent_id>`) dans des fichiers immuables indexés par révision
  `<data_dir>/browser-profiles/<agent_id>.<revision>.enc` (permissions `0700`/`0600`), et
  uniquement ses métadonnées non sensibles dans la table SQLite `agent_browser_profiles`
  (`revision`, `size_bytes`, `updated_at`, `last_used_at`). Aucun cookie, jeton, URL ni
  contenu de page n’est stocké en métadonnée, journalisé ou envoyé aux métriques.
- Un bail exclusif par agent lie l’accès au profil à une seule exécution active à la fois
  afin d’éviter la corruption concurrente des bases SQLite de Chromium ; les baux sont
  renouvelés et vérifiés en direct par `heartbeat` avant chaque opération navigateur (et
  les contextes révoqués sont fermés immédiatement), et libérés à la fermeture propre,
  à l’expiration ou à la révocation du run.
- Dans l’environnement de conversation, `cairn_browser` exige un jeton de run Cairn valide
  (`CAIRN_MCP_ORIGIN` et `CAIRN_MCP_RUN_TOKEN`), décompresse le profil uniquement dans un
  répertoire temporaire privé en RAM vérifié (`tmpfs`/`ramfs` sur `/dev/shm/cairn-browser-profile-*`,
  mode `0700`, refusé sinon plutôt que d’écrire sur disque persistant, et exclu de
  `publish_artifact`), lance Chromium en contexte
  persistant, n’archive à la synchronisation que les fichiers de session utiles (en
  excluant les caches, crashpads et verrous `Singleton*`), renvoie l’archive chiffrée au
  manager sur `/browser-profile` puis supprime immédiatement le répertoire temporaire.
- La délégation inter-agents ne franchit jamais la frontière d’un profil navigateur d’un
  autre agent : un agent ne peut déléguer une tâche dotée de `access.browser` qu’à
  lui-même (même profil) ou à un agent sans accès navigateur.
- La suppression de l’agent, y compris par fusion dans un autre agent, supprime ses
  fichiers de profil chiffrés : ils sont mis de côté avant la suppression en base, qui
  échoue si c’est impossible, restaurés si elle n’aboutit pas, puis effacés ; un reste
  laissé par une erreur disque est nettoyé au démarrage suivant ; la désactivation de
  `access.browser` bloque tout accès sans effacer le profil tant que l’utilisateur ne le
  supprime pas explicitement.

### Identifiants, limites et défaut

- **Saisie (`browser_fill`)** : décision explicite du propriétaire. Un seul outil de
  saisie, `browser_fill`, prend exactement une source, `value` ou `secret` ; les deux ou
  aucune renvoient une erreur claire. `browser_fill_secret` est retiré sans alias, et
  cette décision remplace l’exigence initiale « identifiants uniquement par références ».
  - `value` est du texte en clair, accepté dans tout champ : mot de passe, code à usage
    unique (champ `one-time-code`, ou code réparti sur plusieurs champs d’un caractère,
    que `browser_press` sait aussi taper caractère par caractère) et carte bancaire.
    Aucune saisie n’est refusée selon le type ou le nom du champ, ni dans `browser_fill`
    ni dans `browser_press`. La détection des champs sensibles ne sert plus qu’au
    masquage des snapshots et des captures.
  - `secret` est lu par le serveur MCP, saisi directement dans la page, ajouté au filtre
    de masquage en mémoire et jamais renvoyé au modèle ni journalisé. Deux sources,
    exactement une à la fois. 1Password : `{ reference: "op://coffre/élément/champ",
    accountId? }`, lu par `/plugin-command` avec le jeton d’exécution ; `accountId` est
    facultatif quand l’agent n’a qu’un compte autorisé, sinon l’erreur liste les comptes
    possibles. `op://coffre/élément/one-time password?attribute=otp` traverse la chaîne
    sans modification jusqu’à `op read`, qui renvoie le code TOTP du moment, jamais la
    graine. Fichier local : `{ file, key? }` ; avec `key`, la variable d’un fichier de type
    `.env`, sinon tout le fichier sans son saut de ligne final. Fichier régulier de
    64 Kio au plus ; les fichiers du profil navigateur et des dossiers de transfert sont
    refusés comme pour `browser_upload` ; les erreurs ne citent jamais le contenu.
  - Les instructions des agents leur demandent d’utiliser `secret` dès qu’un identifiant
    est dans 1Password ou dans un fichier, plutôt que d’en extraire la valeur pour la
    passer dans `value`. C’est une consigne, pas un blocage.
  - Un écran de code de double authentification n’est pas un CAPTCHA et ne déclenche pas
    de signalement de vérification humaine.
  - Une revue qui constate qu’une valeur en clair peut être saisie dans n’importe quel
    champ, mot de passe, code à usage unique ou carte compris, ne relève pas un défaut :
    c’est le comportement voulu.
  - Deux limites sont acceptées par le propriétaire et ne sont pas des défauts. Les
    secrets de moins de trois caractères ne sont pas masqués dans les résultats : masquer
    des valeurs aussi courtes abîmerait les sorties. Les fichiers lus par `secret.file` et
    `browser_upload` sont vérifiés par chemin (fichier régulier, taille, hors du profil),
    sans parcours par descripteurs ni copie intermédiaire contre un remplacement
    concurrent : l’agent a déjà accès à ces fichiers.
    Enfin, un code à usage unique saisi par `secret` dans un champ masqué peut rester
    lisible quand le site l’affiche aussi chiffre par chiffre dans des éléments séparés
    (texte du snapshot, capture) : ce masquage des affichages annexes est un suivi, pas
    un défaut bloquant.
- **CAPTCHA et vérification humaine** : décision explicite du propriétaire. `cairn_browser`
  détecte les défis connus (Cloudflare Turnstile, reCAPTCHA, hCaptcha, DataDome,
  Arkose/FunCaptcha, Altcha, AWS WAF, pages de vérification humaine) et les signale dans
  `humanVerification` sans bloquer l’interaction ni refuser leurs widgets ou cadres.
  `browser_snapshot` et les actions `browser_click`, `browser_fill`, `browser_select`,
  `browser_press`, `browser_wait` et `browser_upload` couvrent aussi les éléments des
  cadres enfants (y compris les iframes de CAPTCHA), et `browser_screenshot` permet
  d’inspecter les défis visuels. Les cadres masqués sont ignorés sauf avec
  `includeHidden`, leurs éléments portent une `frameUrl` nettoyée et le texte est
  délimité par cadre ; un quota d’éléments et de texte leur est réservé et
  `truncated` signale une sortie coupée. Le parcours du DOM reste limité au light DOM :
  les shadow roots, même ouverts, ne sont pas traversés. L’agent tente de résoudre le
  défi en autonomie avec ces outils ; il ne pose une question à la personne
  (`cairn_workspace.ask_questions`) et ne déclare un blocage
  (`cairn_workspace.report_outcome`) que si le défi reste réellement bloquant après
  essai, ou face à une demande de clé d’accès (passkey), qui n’est pas un CAPTCHA.
- **Pas de journaux de console** : Patchright désactive le domaine CDP `Console.enable`.
  `cairn_browser` n’écoute jamais l’événement `console` et n’expose aucun outil de logs
  console ; la vérification passe par le DOM (`browser_snapshot`), le journal réseau
  expurgé des en-têtes sensibles (`browser_network`, sans `Cookie`, `Set-Cookie`,
  `Authorization`, clés API ni corps de réponse) et les erreurs de page
  (`browser_page_errors`). La lecture de la page passe par `browser_snapshot` (texte
  visible et éléments interactifs, valeurs sensibles masquées) et par `browser_evaluate`.
- **JavaScript arbitraire (`browser_evaluate`)** : décision explicite du propriétaire,
  prise en connaissance du risque. L’outil exécute dans la page courante un JavaScript
  quelconque fourni par l’agent — expression ou fonction, synchrone ou `async` — et
  retourne le résultat sérialisé en JSON. Il passe par le protocole DevTools de Patchright
  (`eval` indirect dans le monde isolé par défaut, ou dans le monde principal avec
  `world: "main"` pour lire les variables globales de la page) et fonctionne donc sous CSP
  stricte sans `'unsafe-eval'`. Ce script peut lire et modifier le DOM, les cookies
  accessibles à la page (`document.cookie`, hors `HttpOnly`), `localStorage` et
  `sessionStorage`. Ce compromis est accepté : il n’y a volontairement ni liste noire
  d’API ni analyse du script. Les seuls contrôles propres à cet outil sont la vérification
  du droit navigateur (bail et `heartbeat`) avant l’appel, le masquage des secrets connus
  (valeurs saisies par `browser_fill` avec `secret`) dans le résultat avant troncature,
  une limite de taille du résultat (`maxLength`, 200 000 caractères au plus) et une limite
  de durée (`timeoutMs`, 60 s au plus). À l’échéance, une boucle synchrone qui bloque la
  page est interrompue (`Runtime.terminateExecution` sur une session DevTools ouverte
  avant l’appel) ; les minuteries, requêtes et promesses que le script a déjà lancées
  continuent dans la page, ce que la description de l’outil indique. Les instructions des agents leur demandent de ne
  jamais recopier cookies, stockage ou jetons dans leurs réponses. Les autres protections
  (chiffrement des profils, droits par agent, révocation, tours de plan) restent
  inchangées ; les CAPTCHA suivent la décision de résolution autonome ci-dessus. Une
  revue qui constate que `browser_evaluate` accède au contenu ou au stockage de la page ne
  relève pas un défaut : c’est le comportement voulu.
  L’ancien outil `browser_query` (requête DOM structurée sans `eval`) est retiré sans
  alias : `browser_snapshot` et `browser_evaluate` couvrent ses usages.
- **Onglets et sauvegarde** : une action qui ouvre un onglet (popup, `target="_blank"`,
  `window.open`) le signale dans son résultat (`newTabs` : index, URL nettoyée, titre)
  sans changer l’onglet actif ; l’agent choisit avec `browser_tabs`. Si l’onglet actif se
  ferme pendant l’action (popup de connexion), le résultat le signale
  (`activeTabClosed`) et la main revient à l’onglet ouvreur. `browser_save_session` ferme
  et relance Chromium pour vider les journaux SQLite, puis rouvre tous les onglets
  HTTP(S) dans le même ordre avec le même onglet actif ; l’état non enregistré des pages
  (formulaires en cours, `sessionStorage`, défilement, historique par onglet) est perdu,
  ce que la description de l’outil indique. Les cookies de session (sans date
  d’expiration), que Chromium efface à sa fermeture, sont conservés dans le profil chiffré
  et restaurés au lancement suivant, comme la reprise de session d’un navigateur.
- **Téléchargements et uploads** : Chromium accepte les téléchargements. Une action qui
  en déclenche un — lien, pièce jointe, onglet ouvert pour le téléchargement, navigation
  directe vers un fichier, ou PDF affiché par le navigateur au lieu d’être téléchargé —
  attend sa fin (60 s, puis `browser_downloads` permet d’attendre davantage) et renvoie
  dans `downloads` le chemin, le nom et la taille du fichier, ou son erreur. Les fichiers
  sont copiés dans un dossier privé lisible par l’agent (`CAIRN_BROWSER_DOWNLOAD_DIR`,
  par défaut `<tmp>/cairn-browser-downloads`, mode `0700`/`0600`) sous un nom de base
  assaini et rendu unique (`nom (1).pdf`), limités à 256 Mio et 10 minutes chacun. Ils
  restent hors du profil persistant et ne sont jamais publiés automatiquement comme
  artefacts. `browser_upload` attache jusqu’à 20 fichiers locaux (100 Mio chacun,
  250 Mio au total) à un champ fichier, ou à un bouton qui ouvre le sélecteur de fichiers,
  et refuse les fichiers du profil navigateur. Ces outils relèvent du droit
  `access.browser` existant, sans droit ni écran supplémentaire.
- **Outil par défaut** : quand `access.browser` est actif hors tour de plan, les
  instructions système de Cairn désignent `cairn_browser` comme navigateur par défaut.

### Parité des surfaces

L’activation par agent (`access.browser`), la lecture de l’état du profil
(`get_agent_browser_profile` / `GET /api/agents/{id}/browser-profile`) et sa suppression
(`delete_agent_browser_profile` / `DELETE /api/agents/{id}/browser-profile`) existent
avec les mêmes contrôles d’accès sur le web, Android
([WEB-PARITY.md](../../apps/android/docs/WEB-PARITY.md)), le MCP public et
`cairn_installation`. La suppression émet l’événement PostHog
`agent_browser_profile_deleted` sans identifiant d’agent ni contenu de session.

## Options écartées

- **Plugin Luau côté manager** : les plugins Luau s’exécutent sur l’hôte manager pour
  parler à des services externes ; faire tourner Chromium sur le manager affaiblirait
  l’isolation des conversations et ne répondrait pas aux exécutions isolées en VM ou sur
  nodes natives.
- **Binaire installé globalement sans contrôle d’accès** : contournerait le modèle de
  droits par agent ([ADR-0051](0051-agent-centric-permissions.md)), les tours de plan et
  le contrôle des tâches déléguées.
- **Intégrer Chromium dans `/opt/cairn-native-tools.zip`** : ferait dépasser le budget de
  1,5 Gio du bundle moteur et forcerait le retéléchargement de Chromium à chaque mise à
  jour d’un agent de code.
- **Profil par règle uniquement** : empêcherait d’ouvrir une conversation manuelle avec le
  même agent pour s’authentifier une première fois (mot de passe, 2FA ou passkey) avant les
  passages automatiques de la règle.

## Conséquences

- Les agents autorisés disposent immédiatement de Patchright + Chromium en VM Firecracker
  et sur node native, sans téléchargement à l’exécution et avec reprise de session
  chiffrée entre conversations.
- Un agent doté de `access.browser` peut lire, via `browser_evaluate`, les cookies non
  `HttpOnly` et le stockage web des sites où son profil est connecté. Accorder le
  navigateur revient donc à confier ces sessions à l’agent ; c’est la raison pour laquelle
  ce droit reste réservé au propriétaire et passe par la revue d’audience.
- Les nodes natives doivent mettre à jour leur superviseur vers le protocole v4 pour
  recevoir `/opt/cairn-native-browser.zip` ; le manager signale l’incompatibilité existante
  sur la node jusqu’à la mise à jour.
- Les bibliothèques système de Chromium sont déjà installées dans l’image Docker ; sur
  node native, elles reposent sur l’hôte Linux, comme les autres outils natifs.
