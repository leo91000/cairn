# Explorer `wait_for`

`wait_for` est l’outil unique d’attente durable : durée, date, fin d’une CI,
résultat d’une tâche ou réponse d’un service. Cairn peut effectuer les
vérifications pendant que la conversation libère son exécution, puis reprendre le
travail autorisé avec un résultat précis.

## Conditions disponibles

Cairn fournit les conditions temporelles `delay` et `at`, `job_finished` et
`task_finished` ;
les plugins accordés à l’agent ajoutent les leurs,
de type `<plugin>_<nom>` (voir les [conditions de plugins](PLUGINS.md#conditions)).
Le plugin GitHub livré en ajoute deux :

- `delay` : reprendre après 1 à 86 400 secondes.
- `at` : reprendre à une date RFC 3339 avec fuseau explicite (`Z` ou décalage), au
  plus 24 heures dans le futur. Une date passée renvoie un résultat immédiatement.
  Les fractions de seconde sont arrondies à la milliseconde supérieure pour ne
  jamais programmer une reprise avant la date demandée.
- `job_finished` reprend la conversation quand une commande lancée avec
  `start_job` et ses descendants sont arrêtés. Utilisez le `jobId` renvoyé
  au démarrage. Un code de sortie non nul reste un résultat à vérifier.
- `task_finished` : une conversation Cairn autorisée (une tâche déléguée par cette
  conversation avec `delegate_task`, ou une conversation d'un autre agent autorisé
  lorsque l'agent dispose de l'accès à l'installation) ne travaille plus : son tour
  est fini sans réveil ni message à traiter, son premier message a été retiré avant
  de démarrer, ou elle est en pause, arrêtée ou supprimée. Une conversation non mise
  en pause dont le tour a échoué ou été arrêté et qui a des messages à traiter reste
  en attente (ADR-0091). Le résultat indique aussi sa pause et son erreur éventuelle,
  y compris un échec de préparation avant son premier tour ; une conversation supprimée
  masque l’erreur. `outcomeStatus` reprend le résultat déclaré (`blocked`, ou
  `completed` pour lever un blocage) ; un tour réussi sans résultat mais avec une
  question en attente donne `needs_input`, et sans question la tâche est terminée
  ([ADR-0099](adr/0099-implicit-completion.md)). Le rapport d'une tâche déléguée
  se lit ensuite avec `task_status` (voir les [tâches déléguées](adr/0059-delegated-tasks.md)).
- `github_workflow` : un workflow GitHub Actions identifié par un projet autorisé,
  un identifiant d’exécution et le SHA complet du commit termine. Le résultat
  inclut sa conclusion et son numéro de tentative. Le compte GitHub accordé à
  l’agent est utilisé ; son jeton reste dans l’installation.
- `github_pr_checks` : les checks requis d’une PR sont observés sur son head
  exact. Les protections classiques et les règles actives de branche fournissent
  les exigences, y compris les checks qui n’ont pas encore publié de résultat.
  Un échec ou une annulation réveille immédiatement ; la réussite exige que tous
  les checks requis soient satisfaits. Les checks facultatifs restent hors de
  cette condition.

## Garder une commande active entre deux tours

Une commande lancée dans le shell du tour s'arrête avec ce tour, même si elle
utilise `sudo`, `setsid` ou `&`. Pour poursuivre une compilation pendant
l'attente, lancez-la avec `start_job` puis enregistrez `wait_for` avec
`job_finished`. Si la compilation dépend de PostgreSQL, démarrez le serveur
dans ce même job et prévoyez son arrêt à la fin de la compilation.

La fin du tour préserve les autres jobs et leur attente. Si Cairn ne peut
pas confirmer l'arrêt d'un processus, il ferme l'environnement par sécurité.
Les résultats encore incertains passent à `unknown`. Le diagnostic indique
l'UID du processus ou, si le système masque son identité, celui du compte
qui a lancé la commande. Repérez le service concerné et ajoutez son arrêt
explicite avant la fin de la commande. Vérifiez les fichiers produits avant de relancer le travail.

## Attendre une durée ou une date

```json
{
  "conditions": [{ "type": "delay", "seconds": 300 }],
  "reason": "Revérifier le déploiement après cinq minutes"
}
```

```json
{
  "conditions": [{ "type": "at", "date": "2026-10-23T09:00:00+02:00" }],
  "reason": "Reprendre à neuf heures"
}
```

L’entrée `conditions` remplace l’ancien champ `condition` : une liste d’une
condition, ou de plusieurs conditions externes groupées (voir
[Attendre plusieurs résultats](#attendre-plusieurs-résultats)).

Les conditions temporelles ne prennent pas de `timeoutSeconds`. Atteindre l’heure
produit `{ "state": "completed", "type": "time", "wakeAt": … }`, tandis qu’un
état externe non résolu dans son délai produit `state: timed_out`. Les conditions
externes gardent un `timeoutSeconds` obligatoire de 1 à 86 400 secondes.

`sleep` disparaît de la liste des outils et de leur dispatcher. Les attentes
qu’il a déjà enregistrées continuent à fonctionner après redémarrage. Les nouvelles
attentes temporelles gardent les champs historiques du minuteur, sans `condition` ;
un champ optionnel `timeCondition` conserve la demande canonique pour distinguer
les répétitions des remplacements entre durée et date. Les anciens binaires
ignorent ce champ et reprennent au même `wakeAt` ; les nouveaux lisent aussi les
anciens minuteurs. L’epoch de compatibilité des données reste donc inchangée.
Les événements historiques `chat.sleep` restent lisibles sur le web et Android.

## Attendre un résultat externe

Exemple pour une dépendance Cairn :

```json
{
  "conditions": [{
    "type": "task_finished",
    "chatId": "11111111-1111-4111-8111-111111111111"
  }],
  "timeoutSeconds": 1800,
  "reason": "Reprendre après la vérification déléguée"
}
```

Exemple pour un workflow GitHub ; les identifiants sont illustratifs :

```json
{
  "conditions": [{
    "type": "github_workflow",
    "projectId": "22222222-2222-4222-8222-222222222222",
    "runId": 123456789,
    "headSha": "1111111111111111111111111111111111111111"
  }],
  "timeoutSeconds": 1800,
  "reason": "Vérifier le résultat de la CI du commit poussé"
}
```

Si le résultat est déjà disponible, l’outil renvoie `deferred: false` et
`observation`. L’agent l’inspecte et continue son tour. Sinon, il reçoit
`deferred: true` et un réveil confirmé, puis termine son tour. Cairn reprend la
même conversation, session et environnement après observation du résultat ou
expiration du délai, une fois l’exécution précédente libérée et selon la capacité.

Exemple pour les checks requis d’une PR :

```json
{
  "conditions": [{
    "type": "github_pr_checks",
    "projectId": "22222222-2222-4222-8222-222222222222",
    "prNumber": 193,
    "headSha": "1111111111111111111111111111111111111111"
  }],
  "timeoutSeconds": 1800,
  "reason": "Reprendre après les checks requis du commit à relire"
}
```

Un nouveau head produit `state: superseded`, avec le SHA actuel. Une PR fermée
ou mergée produit `state: closed`, avec son état GitHub. Ces observations
interrompent l’attente de l’ancien commit. L’absence de checks requis produit
`conclusion: no_required_checks` ; elle ne prouve pas que la CI a réussi. Une PR
peut avoir de nombreux jobs facultatifs, comme Cairn sans checks imposés par des
protections de branche. Leur vérification reste nécessaire avant un merge demandé.

Les résultats listent au plus 100 checks requis, présents et manquants confondus,
et indiquent une troncature ; les comptes et la décision utilisent l’ensemble
observé. Les échecs sont prioritaires dans les détails. Les conclusions GitHub
`SUCCESS`, `NEUTRAL` et `SKIPPED` satisfont un check requis. Les checks manquants,
`EXPECTED` et en cours gardent l’attente. Les règles de workflows obligatoires
qui ne sont pas des status checks ne sont pas prises en charge : elles donnent
une observation d’indisponibilité plutôt qu’une réussite supposée.
Un legacy status ne fournit pas son identité d’application. Si son nom correspond
à plusieurs exigences d’applications, son attribution est ambiguë : la condition
signale aussi une indisponibilité et demande une vérification directe de la PR.

Une conclusion `failure`, `cancelled` ou `timed_out` est aussi un résultat utile :
elle réveille l’agent pour qu’il puisse diagnostiquer le problème. Attendre
uniquement un succès masquerait les échecs jusqu’à l’expiration du délai.

## Attendre plusieurs résultats

Il n’y a pas de plafond fonctionnel sur le nombre de conditions. Les groupes restent
plats et chaque condition doit être distincte après normalisation. La taille des
requêtes, la mémoire et le temps de traitement restent des contraintes physiques ;
les résultats ne sont pas tronqués pour l’agent.

L’enregistrement vérifie au plus quatre conditions de plugin en parallèle, puis
rend la main. Les autres sont enregistrées immédiatement comme en attente et
vérifiées par l’observateur durable : au plus 16 cibles distinctes par passage,
quatre en parallèle, avec déduplication et nouvelle vérification des autorisations.
Un grand groupe peut donc rendre `deferred: true` même si des résultats distants
sont déjà disponibles mais pas encore observés. Le délai du groupe reste global.
Sur le web et Android, le résumé indique le nombre de résultats reçus et
l’heure limite. Dépliez la carte pour voir dix conditions par page. En pause
et dans l’historique, la jauge regroupe les résultats par état au-delà de dix conditions.

Avec plusieurs conditions différentes, `mode` choisit quand reprendre :

- `all` : quand chaque condition a un résultat ;
- `any` : dès qu’un premier résultat est observé.

Les groupes acceptent `task_finished`, `job_finished` et les
conditions des plugins accordés. Le mode `any` accepte aussi les conditions
temporelles. Chaque membre conserve ses contrôles d’accès : les tâches
déléguées restent réservées à leur conversation demandeuse, sans exiger
l’accès installation. Les résultats déjà enregistrés sont revérifiés au réveil
si les permissions ou l’origine du projet ont changé.
Lorsque la conversation cible devient prête avant l’échéance, Cairn enregistre
le résultat dans chaque attente concernée. Le résultat reste disponible si
la cible reprend du travail avant la reprise de la conversation qui attend.
Le dernier tour peut être fini alors qu’un réveil ou un message reste en
attente. Une tâche déléguée en pause garde l’état observé à sa mise en pause.

```json
{
  "conditions": [
    { "type": "task_finished", "chatId": "11111111-1111-4111-8111-111111111111" },
    { "type": "task_finished", "chatId": "33333333-3333-4333-8333-333333333333" },
    {
      "type": "github_pr_checks",
      "projectId": "22222222-2222-4222-8222-222222222222",
      "prNumber": 193,
      "headSha": "1111111111111111111111111111111111111111"
    }
  ],
  "mode": "all",
  "timeoutSeconds": 3600,
  "reason": "Fusionner une fois la doc, la migration et la CI terminées"
}
```

Un résultat n’est pas une réussite : un échec, une annulation ou une
indisponibilité comptent comme résultat. `all` attend donc toutes les conditions,
même après un échec, et l’agent examine ensuite chaque résultat. `timeoutSeconds`
est l’échéance du groupe, pas celle des tâches attendues : à l’expiration, l’agent
reprend avec les résultats déjà arrivés et les tâches continuent.

L’observation du groupe garde les résultats disponibles au moment où Cairn
enregistre sa résolution. Les autres membres ont un résultat `null`.
Exemple abrégé d’un groupe `any` repris au premier résultat :

```json
{
  "state": "completed",
  "type": "group",
  "mode": "any",
  "members": [
    {
      "condition": { "type": "task_finished", "chatId": "11111111-1111-4111-8111-111111111111" },
      "result": { "state": "completed", "type": "task_finished", "status": "failed" }
    },
    {
      "condition": { "type": "task_finished", "chatId": "33333333-3333-4333-8333-333333333333" },
      "result": null
    }
  ]
}
```

Chaque condition de plugin du groupe est observée, dédupliquée et planifiée
séparément. Les résultats sont enregistrés sur le réveil au fur et à mesure
(`members`). La carte active indique la tâche restante ou un problème. Le détail
donne le mode de reprise, le motif et les résultats. Un travail de fond affiche
son nom si disponible. Les liens GitHub ouvrent la PR ou l’exécution Actions
suivie. Une fois la conversation reprise, la liste se replie derrière la jauge
segmentée décrite dans l’ADR-0060. Le groupe reçoit son
résultat et un événement `wait_ready` dès qu’il peut reprendre. La détection des
cycles parcourt toutes les exécutions accessibles, sans plafond sur leur nombre.

Une condition seule garde exactement l’enregistrement précédent. Un groupe est
stocké comme `condition: { type: "group", mode, conditions }` avec un tableau
additionnel `members`. La version précédente le lit comme une condition non prise
en charge et reprend l’agent avec une observation `unavailable`, sans perdre ni
mal interpréter l’attente : l’epoch de compatibilité des données reste inchangée.
Voir [la décision](adr/0060-grouped-wait-conditions.md).

## Gain par rapport à une boucle de vérification

Pour une attente illustrative de 20 minutes :

| Approche | Travail du LLM pendant l’attente | Vérifications de la source | Ressources de la conversation |
| --- | --- | --- | --- |
| Commande de statut toutes les 60 secondes | Environ 20 reprises d’inférence pour décider d’attendre encore | Environ 20 appels | L’exécution reste active si le processus attend dans la VM |
| `wait_for` avec `delay: 60`, puis vérification | Environ 20 continuations et vérifications | Environ 20 appels | Libérées entre les continuations |
| `wait_for` avec condition externe | Une inscription, puis une continuation avec le résultat | Effectuées par Cairn ; environ 40 vérifications avec une cadence de 30 secondes | Libérées pendant l’attente |

Ces comptes illustrent le mécanisme ; ils ne mesurent ni des tokens ni un prix.
Le gain principal est de retirer l’inférence et la VM de la boucle d’attente.
Les requêtes nécessaires pour observer le service existent toujours.

Une dépendance Cairn est vérifiée par le scheduler existant, normalement chaque
seconde. Les conditions de plugins sont vérifiées par un observateur séparé,
normalement toutes les 30 secondes. Le temps réel de reprise dépend aussi de la libération de
l’exécution précédente, des comptes et de la capacité de la node.

Le test du worker avec un seul créneau vérifie que la conversation se termine,
laisse sa dépendance s’exécuter, puis reprend la même session avant son minuteur
de secours. Il utilise le transport natif de fixture ; la rétention et l’éviction
des VM suivent la politique existante des réveils durables.

## Possibilités et préconditions

| Cas | Ce que cela permettrait | État et travail nécessaire |
| --- | --- | --- |
| Exécution Cairn terminée | Enchaîner une tâche après une dépendance et libérer un créneau pour elle | Disponible, avec accès à l’installation, y compris pour les exécutions d’autres agents |
| Workflow GitHub terminé | Reprendre pour analyser la réussite, les logs d’un échec ou une annulation | Disponible, avec projet, run ID et commit précis |
| Checks requis d’une PR | Reprendre quand les contrôles requis du commit sont satisfaits ou sur un premier échec | Disponible ; exigences des protections classiques et règles actives, checks manquants inclus |
| Nouveau commit sur une PR | Abandonner une attente devenue obsolète et vérifier le nouveau commit | Disponible pour `github_pr_checks`, avec résultat `superseded` explicite |
| Review GitHub humaine | Reprendre après une décision de review sur le commit attendu | Définir les reviewers requis et traiter les approbations périmées ou révoquées |
| Review d’un agent indépendant | Reprendre après la fin de la review et lire les findings | Ajouter une source durable de fin de sous-agent et sa délégation d’accès ; les outils natifs de collaboration ne sont pas des runs Cairn |
| Plusieurs dépendances | Attendre tout un groupe ou la première réponse utile | Disponible avec `mode: all` / `any`, plusieurs conditions externes ; les échecs comptent comme résultats |
| Chaîne de tâches | Construire, vérifier puis publier dans des exécutions distinctes | Les dépendances simples sont disponibles ; les cycles sont rejetés, sans plafond de longueur |
| Réponse utilisateur | Suspendre la conversation jusqu’à une réponse, sans garder sa VM active | Prolonger les questions durables existantes et conserver leur état à la fin du tour |
| Approbation explicite | Reprendre lorsqu’une action préparée est autorisée | Lier la réponse à l’action exacte et à sa version ; le réveil doit transporter la décision vérifiée |
| Build ou commande longue | Attendre un job qui continue indépendamment du tour | Créer d’abord des jobs gérés avec identifiants, résultat et annulation ; ils gardent leurs propres ressources |
| Déploiement terminé | Vérifier l’environnement et la version attendus puis continuer | Ajouter une source de statut de déploiement, liée au commit et à l’environnement |
| Service prêt | Reprendre après disponibilité d’un service ou d’une version | Ajouter un adaptateur à endpoint fixe, avec auth et critères de disponibilité définis |
| Import/export terminé | Enchaîner après un travail exécuté par un service externe | Ajouter un adaptateur de job avec identité et résultat durables |
| Artifact disponible | Reprendre après publication ou traitement d’un fichier | Observer un artifact géré ou le job qui le produit, avec ses permissions |
| Message d’un plugin ou connecteur | Inspecter un événement reçu, par exemple dans une intégration de discussion | Nécessite une source installée et autorisée, un événement identifié et une politique sur les données reçues |
| Credential reconnecté | Continuer après intervention du propriétaire | La file des comptes gère déjà une partie de ce cas ; une attente dédiée ne doit pas accorder de nouveaux droits |
| Capacité ou node disponible | Reprendre quand un travail peut être admis | L’admission et le placement le gèrent déjà ; une observation ne remplace pas une réservation |
| Date ou retry après délai | Continuer après une heure donnée ou un délai de service | `wait_for` propose `delay` et `at`. Les programmations Horloge servent aux travaux récurrents |
| Processus local ou fichier produit dans la VM courante | Attendre une commande locale sans interrompre son travail | Utiliser l’attente native ; une attente qui libère la VM exige un job ayant sa propre exécution |

Cette matrice sépare les capacités livrées des extensions à concevoir. Une
condition sert à observer un état. Les actions qui suivent restent dans le
périmètre de la demande initiale et des permissions courantes.

## Contrat de reprise

- Un seul réveil par conversation. Une répétition identique conserve l’échéance.
  Une autre demande remplace la précédente, y compris entre durée, date et résultat.
- Le timeout est obligatoire pour une condition externe ou un groupe, entre
  1 seconde et 24 heures, et interdit pour les conditions temporelles. Dans une attente
  conditionnelle, `wakeAt` représente l’échéance de secours, pas l’heure minimale
  de reprise. Un résultat disponible peut provoquer une reprise plus tôt.
- Les résultats indiquent `completed`, `timed_out`, `unavailable`, `superseded`
  ou `closed`. Une reprise
  apporte une observation et demande de vérifier l’état actuel avant d’agir.
- Un nouveau message (ou un message en file passé en pilotage du tour), un arrêt,
  une annulation, une suppression, un échec terminal ou une reprise manuelle d’un
  run invalide son ancien réveil. Un message mis en file par une personne pendant
  le tour (écrit ou modifié en dernier par elle) le remplace aussi à la fin du tour ;
  les messages des règles et des agents attendent sinon la reprise. La file part
  alors dans l’ordre, et la première entrée lancée (éventuellement un message plus
  ancien d’une règle) signale à l’agent l’attente annulée pour qu’il la reprogramme ;
  une relance après un lancement annulé avant admission ne porte plus cette note
  ([ADR-0065](adr/0065-durable-conversation-wakeups.md)). La pause de file
  conserve la demande et son échéance.
- L’inscription capture ses contrôles initiaux et la révision des messages dans
  une transaction courte, sans requête réseau. Elle revalide le grant après une
  lecture GitHub et vérifie aussi les messages déjà délivrés pendant cette
  lecture. Le callback ne peut pas restaurer
  une attente annulée ou remplacée.
- Le lancement revalide le réveil, les permissions et l’observation dans sa
  transaction. Le résultat ne devient jamais un faux message utilisateur.
- Les attentes redémarrent depuis les données persistées. L’expiration reste
  utilisable si la source externe est momentanément inaccessible.

### Tour qui ne se termine pas

Cairn ne reprend automatiquement qu’après la fin prouvée du tour qui a programmé
l’attente (run `succeeded`). Si ce tour reste `running` alors que le résultat ou
l’échéance est arrivé, `waitResume` de la conversation l’indique. Les résultats
disponibles pendant le tour incluent les reçus de jobs gérés. Après
l’inscription d’une condition de plugin, Cairn attend la fin du tour pour
la vérifier de nouveau. Son échéance peut donc rendre l’attente prête
avant son résultat.

L’état reste `waiting_for_turn` tant que le tour a progressé depuis moins de 10 minutes (60
minutes après que le moteur a annoncé attendre ses propres tâches de fond), qu’un
outil reste ouvert ou que ses arguments arrivent encore, qu’un job géré du run
tourne encore ou que le tour détient une
entrée réclamée (seul Stop s’applique alors), puis `blocked`. Arrêter le
tour arrêterait aussi ce job : la reprise n’est donc pas proposée tant qu’il tourne.
Une pause de la conversation retient la reprise demandée (`stopping`) jusqu’à sa levée.
Un tour que Cairn suspend lui-même (réservation exclusive, nœud en mise à jour ou
attendu, gel des processus par la protection du stockage) n’est jamais déclaré
`blocked`. Le délai de silence redémarre quand Cairn lève la suspension.
Un outil ou un sous-agent encore ouvert et la finalisation du tour par Cairn n’ont pas
de limite : seul Stop les interrompt, et il annule l’attente. Cairn enregistre la
fin du tour arrêté avec le statut `cancelled`, y compris si l’arrêt se termine
après un redémarrage. Les hooks observent cette fin. Le relais d’un plugin qui
a transmis le message attend la réponse du tour de reprise.
Une nouvelle sortie de l’adaptateur, même un message qui semble final,
rafraîchit le délai de silence sans prouver la fin du tour. Les rejeux
identifiés, les heartbeats et les journaux de statut ne rafraîchissent pas le délai.
Cairn tient aussi compte des marqueurs de tour, des nouvelles tentatives, des
limites signalées par le moteur et de l’horloge de progrès du worker.
Si le suivi du worker est incomplet, Cairn conserve
le dernier état de chaque élément du tour avec l’attente. La lecture de la
conversation consulte cet état actualisé à chaque événement. Une pensée
tronquée ne compte comme progrès que si sa taille augmente. Chaque passage à
`blocked`, une fois par période sans progrès, est annoncé par un événement de
statut et une trace qui ne contiennent que les identifiants et les durées.
Cairn garde l’attente si le masquage d’un secret l’empêche de vérifier la fin
d’un outil du tour. Une nouvelle tentative après un changement de compte
repart avec sa propre horloge d’activité.

La reprise reste explicite : `resume_chat_wait` (web, Android, MCP public et
`cairn_installation`, scope `run`) arrête ce tour avec le Stop ordinaire et son
fencing, sans mettre la conversation en pause ni annuler l’attente. Une fois
l’arrêt confirmé, la conversation reprend avec le résultat conservé, la même
session et le même espace de travail ; le texte de reprise demande à l’agent de
vérifier les effets de ses dernières actions plutôt que de les rejouer. Les
messages en file attendent la reprise. Si un nouveau message remplace l’attente
pendant l’arrêt, les messages déjà en file gardent leur place. La demande est
refusée pour un réveil changé ou un tour encore actif ; sa répétition pendant l’arrêt ne refait rien, et
après la reprise l’ancien réveil est refusé. Si le tour arrêté détenait une entrée
déjà réclamée, l’arrêt suit la règle ordinaire de Stop. Stop, un nouveau
message ou une reprise manuelle du run gardent leur sens et annulent l’attente.
Si Cairn retire l’environnement avant la fin confirmée du tour ou avant le
lancement de la reprise demandée, `environment_lost` signale la perte de la session et de
l’espace de travail. L’attente et les résultats enregistrés sont conservés.
Après la révocation d’un nœud inaccessible, Cairn attend la fin de son bail
et conserve le résultat si le démarrage de la reprise reste incertain.
La carte affiche l’issue du job et le reçu complet reste associé au run.
Un reçu enregistré après l’échéance reste consultable tandis que l’observation
de l’attente conserve son état à l’échéance.
Un nouveau message démarre un nouvel environnement.
À la lecture de l’attente et de son historique, Cairn vérifie les accès actuels
à chaque résultat enregistré. Pour un plugin, la vérification porte sur les
instances autorisées à produire ce résultat et sur l’origine observée du projet.
Si ces accès changent, le flux renouvelle l’historique affiché par le web et
Android, y compris après une reconnexion au même curseur.
Cairn charge l’observation autorisée pour l’agent au lancement. Les métadonnées
du run gardent le motif de reprise. Un changement d’accès pendant la préparation
bloque le plan avant son envoi.

Les erreurs temporaires d’un plugin maintiennent l’attente jusqu’à la prochaine
vérification ou au délai de secours. Un changement d’origine du projet, une
identité de workflow incompatible ou le retrait de l’instance accordée à l’agent
produit une observation d’indisponibilité. Une réduction des permissions de
l’agent bloque la préparation de sa reprise.

## Observer GitHub et préparer les prochaines sources

Le plugin GitHub utilise le compte accordé à l’agent. Les observateurs identiques
partagent une vérification par agent, permissions et origine de projet. Chaque lot
contient au plus 16 cibles et quatre observations simultanées, chacune dans un worker
Luau. Le scheduler vérifie les attentes toutes les 30 secondes, sauf délai plus long
demandé par le plugin. Un workflow requiert un appel. Une PR en requiert normalement
quatre, au plus dix avec la pagination. Une observation est bornée à 40 secondes.

Un [webhook GitHub](https://docs.github.com/en/webhooks/webhook-events-and-payloads)
configuré dans les règles du dépôt peut avancer la prochaine observation du workflow
ou des checks correspondants. Cairn vérifie toujours le projet, le grant, le SHA et
l’état de GitHub par la lecture autorisée habituelle avant de résoudre l’attente.

Les [Tasks MCP](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/tasks)
de la spécification 2025-11-25, encore expérimentales, décrivent des identifiants
durables, des résultats différés et l’annulation. Elles pourraient servir aux
jobs gérés et à leur interopérabilité. Le réveil de la conversation reste une
responsabilité du scheduler Cairn. Les conditions livrées utilisent le
protocole ordinaire des outils MCP.

Les groupes de dépendances sont disponibles. Les autres sources peuvent suivre
les usages observés, avec un identifiant stable, une lecture autorisée, un
résultat explicite et un timeout. Le Fil distingue désormais une conversation
différée dans sa section « Waiting » (« Reprise prévue » sur Android), avec une
carte unique par attente dans la conversation. L’attente ne commence qu’à la fin
du tour : sa carte suit donc ce que l’agent a fait après l’appel, et sa raison est
limitée à trois lignes, dépliables. Les notifications doivent encore la distinguer
d’un travail achevé.


## Programmations

Une programmation Horloge ouvre une conversation ordinaire. L’agent peut y
utiliser `wait_for` et poser une question comme dans les autres conversations.
La condition de chevauchement proposée à la création garde le créneau suivant
libre tant qu’une conversation de cette règle travaille ou attend un réveil.

Désactiver la règle empêche ses futurs lancements. Le réveil reste attaché à sa
conversation. La pause de la conversation retient sa reprise et l’arrêt
annule son attente.
