> Statut : Format et transport remplacés par l’[ADR-0088](0088-native-directories-and-direct-vm-images.md). La migration du stockage des conversations existantes et sa cause d’expiration, le journal, sa consolidation et sa facturation ont été retirés par [#913](https://github.com/leo91000/cairn/pull/913) (`64c824567`), et le cache mémoire des nodes par [#914](https://github.com/leo91000/cairn/pull/914) (`f30a23879`). Les règles de rétention, d’autorisation, de changement de node, de placement et de révocation restent applicables.

# Disques de conversation locaux à leur node, sans S3

Date : 12 novembre 2026. Statut : accepté par Léo.

Cette décision remplace l’[ADR-0076](0076-direct-node-storage-transfers.md) et
l’[ADR-0009](0009-s3-backed-disks-required-on-every-node.md) (sauf le journal local
comme format unique du disque), ainsi que la conservation de l’environnement lors
d’un déplacement ([ADR-0002](0002-conversation-movement-by-pause-and-resume.md)), la
publication des disques
([ADR-0008](0008-current-disk-publication-without-archives.md),
[ADR-0010](0010-shared-block-incarnations.md),
[ADR-0021](0021-final-publication-without-blocking-the-next-turn.md),
[ADR-0023](0023-periodic-journal-capture-without-guest-freeze.md),
[ADR-0027](0027-stopped-disk-publication-reader.md),
[ADR-0036](0036-compressed-immutable-disk-objects.md)) et la conversion et la
réutilisation des disques entre backends
([ADR-0054](0054-explicit-conversation-backend-migration.md),
[ADR-0082](0082-move-vm-disks-between-execution-backends.md)). Les statuts des ADR
partiellement concernées indiquent ce qui reste applicable.

## Contexte

Depuis l’[ADR-0009](0009-s3-backed-disks-required-on-every-node.md), le disque de
travail d’une conversation est un journal local durable dont les générations sont
publiées sur S3. La reprise sur une autre node, l’éviction du cache, la récupération
après la perte d’une node et la migration entre VM et natif reposent sur ces
publications. Cela impose au manager un bucket et ses identifiants, et à Cairn un
pipeline de publication, des manifestes, des blocs chiffrés et compressés partagés,
leur collecte, des transferts directs et leur qualification. S3 ne sert qu’aux
disques de travail : l’historique, les pièces jointes, les artefacts et leurs liens
publics sont conservés par le manager sans lui. Léo juge que cette complexité
dépasse le bénéfice d’un déplacement sans perte.

## Décision

L’environnement de travail d’une conversation est purement local à sa node
d’exécution. Il n’en existe aucune copie distante : la perte ou la révocation d’une
node entraîne la perte des fichiers de travail des conversations qui s’y trouvent.
Leur historique, leurs pièces jointes et leurs artefacts restent conservés.

Le disque garde son format : le journal local durable
([ADR-0007](0007-demand-paged-disks-with-durable-local-journal.md),
[ADR-0011](0011-segmented-local-journal.md)), exposé par ublk à la VM ou au
contrôleur natif. Jusqu’ici, seul l’acquittement d’une publication S3 libérait les
segments du journal. La node consolide désormais elle-même le journal de chaque
disque, afin que son volume reste borné par celui du disque. Aucune donnée d’un
disque n’est retirée de sa node tant que l’environnement existe : la reprise sur la
même node rouvre le journal. Arrêter une VM retenue conserve son disque sur la node,
et aucune publication ne conditionne plus cet arrêt. Le manager ne publie, ne
restaure et ne collecte plus aucun disque.

### Expiration de l’environnement

Changer de node revient à faire expirer l’environnement puis à démarrer un
environnement vide sur la destination, comme après une expiration pour inactivité
([rétention des conversations](../CONVERSATION-RETENTION.md)). La conversation
conserve son historique, ses pièces jointes et ses artefacts. La session suivante
reçoit l’historique visible, et l’agent est prévenu de la perte des fichiers et de
la date de l’expiration. L’historique de la conversation et cet avertissement
indiquent la cause : inactivité, changement de node, révocation de la node ou
migration du stockage.

Quelle que soit la cause, inactivité comprise, l’expiration retire immédiatement
l’ancien environnement de la conversation : l’état bloquant de nettoyage disparaît,
y compris pour les environnements qui s’y trouvent déjà. La suppression de l’ancien
disque se poursuit en arrière-plan sur sa node et ne bloque ni les messages ni un
changement de node : la node le supprime quand elle est joignable, et il est oublié
si elle est révoquée. Une node supprime l’ancien disque d’une conversation avant
d’admettre son nouvel environnement. Un nouvel environnement n’est admis qu’après
l’arrêt confirmé de l’exécution précédente de la conversation, ou l’échéance de son
bail si sa node est injoignable. La suppression d’une conversation garde le
comportement de l’[ADR-0041](0041-immediate-conversation-deletion.md), sans effacer
d’objet distant ; un disque resté sur une node révoquée est oublié.

Un nouvel environnement garde le backend enregistré de la conversation. Pour un
environnement déjà expiré, qui n’a plus de fichiers à perdre, choisir la prochaine
node ou le prochain backend passe par les choix de placement existants ou par
`migrate_chat_backend`, sans avertissement.

### Rattrapage des anciens disques

Le manager recherche aussi les disques matérialisés restés sans demande de
suppression. Il traite au plus un nouveau disque par node joignable et par
passage, en commençant par la plus grande allocation enregistrée. Il le fait
en arrière-plan avant la réserve de démarrages natifs et lors du placement
avant d’envisager l’expiration anticipée d’un environnement inactif.

Le contrôle et l’inscription dans la file de suppression sont atomiques. La
conversation et son exécution ont disparu, ou le point de reprise désigne
explicitement une autre node. Un placement encore local, une tentative non
libérée sur la node, une expiration en cours ou une identité de disque ambiguë
interdisent de créer une nouvelle demande. La reprise reste locale et les
anciens noms physiques restent sous la responsabilité de la migration.
Le contrôleur local configuré peut recevoir une demande même au repos, sans
battement périodique. Sur une node révoquée, seule la référence est oubliée,
sans crédit d’espace physique.

Aucun délai supplémentaire ne s’applique aux fichiers déjà détachés. La perte
est définitive dès la suppression ou le changement confirmé. La file empêche
la réutilisation du disque et conserve la même demande en cas de déconnexion.
Le manager journalise l’allocation retirée après acquittement. Seule la capacité
observée permet de compter les gains physiques sur une node native. Ce rattrapage
reste actif lorsque l’expiration pour inactivité est désactivée.

Si aucune destination ne convient, le placement attend au plus une période
de nouvelle tentative (60 secondes) pour une suppression récente, puis autant
pour sa mesure, avant d’expirer une conversation sur une autre node. Une
suppression en échec ne retarde pas ce choix. Une autre destination prête
reste utilisable immédiatement.

Le bouton de nettoyage et les deux outils enregistrent tout le lot et ses
demandes de suppression dans une seule transaction. Les clients choisissent
un identifiant avant l’envoi. La perte d’une réponse impose seulement une
lecture de progression. Pendant sept jours, le même identifiant retrouve les
mêmes demandes sans ajouter de nouveaux disques. Une suppression acquittée
est comptée une fois par lot, même si la conversation a recréé un autre disque.
Les refus et les nouvelles tentatives automatiques sont distingués. Le délai
de consultation ne limite pas la durée de la file de suppression.

### Changement de node confirmé

Avant un changement de node, le web et Android affichent, et le MCP public et
`cairn_installation` renvoient, un avertissement du type : « Les fichiers de travail
de cette conversation seront perdus. L’historique, les pièces jointes et les
artefacts sont conservés. » La confirmation de cette perte est un paramètre nouveau
et distinct, exigé par toute opération qui change la node d’un environnement
existant : l’opération `move_to_node` du MCP public et de `cairn_installation`,
utilisée aussi par le web et Android, l’outil `move_to_node` de l’espace de travail
d’un agent et `migrate_chat_backend`. Le `confirm: true` existant de
`migrate_chat_backend` ne suffit plus lorsque l’environnement existe encore. Une
demande sans la nouvelle confirmation est refusée avec cet avertissement.
`get_chat_backend_migration` reste un aperçu en lecture seule qui le présente.

La destination et les autorisations sont vérifiées avant l’expiration, qui est
irréversible. Le changement interrompt ensuite le tour en cours et clôt les
questions ouvertes. La première admission du nouvel environnement est imposée sur la
destination et attend la capacité de cette node tant qu’elle reste autorisée et non
révoquée ; si elle cesse de l’être, le placement automatique choisit la node. La
conversation n’est pas fixée à cette node. Tant que cette première admission attend,
un nouveau choix explicite (changement de node, `migrate_chat_backend` ou choix de
placement) remplace la destination imposée, sans avertissement ; un placement fixé
sur une autre node est retiré par le changement de node. Sauf lorsque l’agent change
lui-même la node de sa propre conversation, celle-ci attend ensuite son prochain
message ; les messages en file démarrent sur la destination, et les attentes
planifiées ou conditionnelles (`wait_for`), y compris celles d’une mission, y sont
conservées et reprennent à leur échéance ou dès que leur condition est remplie. Une
mission active qui n’attend rien y reprend automatiquement.

Un agent peut aussi changer sa propre conversation de node, avec l’outil
`move_to_node` de son espace de travail ou avec `cairn_installation`, à condition de
confirmer explicitement la perte de ses fichiers. Son tour s’arrête, l’environnement
expire, puis la conversation reprend automatiquement sur la destination dans un
environnement vide, avec l’avertissement d’expiration décrit plus haut.

Une node n’exécute qu’un backend : faire passer une machine de VM à natif, ou
l’inverse, enrôle une seconde node avec son propre stockage ([exploitation des nodes
natives](../NATIVE-NODES.md)). La migration d’une conversation entre VM et exécution
native est donc un changement de node : même confirmation, même expiration,
environnement vide sur le backend de destination. Ses vérifications d’autorisation
et d’autorité native restent celles des
[ADR-0054](0054-explicit-conversation-backend-migration.md) et
[ADR-0082](0082-move-vm-disks-between-execution-backends.md). Le montage natif d’un
disque créé en VM et la conversion physique d’un disque créé en natif n’ont plus de
source à lire ; ils sont retirés.

### Placement et révocation

Le placement automatique ([ADR-0073](0073-automatic-agent-placement.md)) continue de
choisir la node d’un nouvel environnement lorsqu’aucune destination n’est imposée,
mais ne change jamais la node d’un environnement existant. La relocalisation faute
de capacité et la reprise automatique sur une autre node après une indisponibilité
sont supprimées. Une conversation dont la node est saturée, en maintenance ou hors
ligne attend cette node. Une conversation dont l’agent n’a plus accès à la node de
son environnement reste arrêtée jusqu’au retour de cet accès ou à un changement de
node confirmé.

Révoquer une node fait expirer les environnements qu’elle contient ; l’environnement
d’une conversation dont la node est simplement perdue expire lors de la révocation
de cette node. Sur le web, Android, le MCP public et `cairn_installation`, la
révocation avertit de la perte des fichiers de travail et exige la même confirmation
distincte ; `revoke_node` refuse une demande qui n’en contient pas. Le prochain tour
de ces conversations démarre un environnement vide par le placement automatique,
sauf pour une conversation fixée à cette node lorsque la révocation n’a pas libéré
les placements (`releasePlacements`) : elle attend que ce choix soit retiré ou
remplacé.

## Conversations existantes

Au déploiement, une migration idempotente fait expirer, avec la cause « migration du
stockage », tout environnement dont le disque dépend d’une publication S3 ou qui se
trouve sur une node déjà révoquée. Aucun bloc n’est rapatrié. Le travail en cours de
ces conversations est interrompu ; leur prochain message, ou la reprise d’une
mission active, démarre un environnement vide. Un environnement qui n’a jamais été
publié et dont la node n’est pas révoquée est déjà entièrement local et reste
utilisable. La migration annule aussi les changements de node, relocalisations,
reprises et migrations de backend en attente, sans les rejouer ni en conserver la
destination.

Cairn n’efface plus aucun objet distant, y compris les suppressions encore en
attente : après la mise à jour, supprimer une conversation ne retire plus ses
anciens blocs du bucket. Les installations mises à jour automatiquement perdent ces
fichiers de travail à la mise à jour, sans autre préavis que la note de version, qui
demande de pousser les commits et de sauvegarder les fichiers à conserver. Le retour
à une version antérieure exige une sauvegarde de la base de données faite par
l’exploitant avant la mise à jour, que le superviseur ne fait pas, et le bucket
correspondant ; les fichiers ne reviennent que dans l’état de leur dernière
génération publiée. La mise à jour n’efface ni `storage-s3.json`, ni les valeurs
`STORAGE_S3_*` de l’environnement, ni la configuration et les données de Garage. Les
nouvelles installations n’embarquent plus Garage ; le superviseur déjà installé ne
retire pas ce service, que l’exploitant arrête et retire, avec le bucket et ses
identifiants, quand aucun retour arrière n’est envisagé. Tant que ces valeurs
peuvent subsister, les processus des agents et des moteurs continuent d’exclure les
variables `AWS_*`, `STORAGE_S3_*` et `ARCHIVE_*`.

## Conséquences

Le manager n’a plus besoin de S3 ni de ses identifiants. Les réglages S3 du web,
d’Android, du MCP public et de `cairn_installation` disparaissent, ainsi que les
variables `STORAGE_S3_*`, l’objectif de synchronisation et le budget de cache de
publication de l’installation et, pour les nodes, l’intervalle de synchronisation,
le délai de retard de synchronisation et le budget de cache propre. L’attente de
capacité préalable à un changement de node (`waitSeconds`, son maximum et son
annulation) disparaît également. Restent la réserve disque et le cache mémoire de
chaque node, les délais de déconnexion et d’arrêt de l’installation, et la limite de
stockage par tâche. Sont retirés la lecture à la demande depuis S3, le codec et le
chiffrement des blocs distants, les manifestes publiés, le pipeline de publication,
les transferts directs, les blocs partagés et leur collecte, l’éviction du cache
propre, la restauration sur une autre node, ainsi que leurs tests et leur
documentation.

La durabilité d’un environnement se limite désormais au disque de sa node.
Une sauvegarde de la machine reste à la charge de son exploitant. Sur une node
native avec négociation de croissance, l’admission compte la capacité physique
et les promesses restantes des exécutions en cours. Elle ne retranche pas de
réserve fixe du volume de travail.

Quand le volume d’une node prioritaire manque de place, le manager peut faire
expirer un environnement inactif avant le délai normal. Il choisit le plus
ancien sur cette node si les environnements éligibles peuvent couvrir le
manque. Il attend la suppression physique et une nouvelle mesure avant
d’expirer le suivant ou d’admettre la tâche qui dépend de cet espace. Si la
node prioritaire ne peut pas libérer assez de place, le manager utilise une
autre node déjà prête. Il envisage une expiration sur les autres nodes dans
l’ordre de priorité seulement si aucune ne peut démarrer la tâche. Une conversation en cours, avec
une reprise, une question ou un message en attente reste protégée. L’expiration
garde l’historique et les artefacts et efface les fichiers de travail. Une
politique d’expiration désactivée désactive aussi cette expiration sous pression.

Le plafond de stockage par tâche facture le socle actif, les journaux conservés
et le `/tmp` géré. Seule la copie interne transitoire de consolidation en est
exclue. Son volume logique est borné par les blocs remplacés, donc par le disque
existant ; elle n’augmente jamais la capacité de travail accordée à l’agent. Elle
reste intégralement comptée dans le budget de la node et chaque nouvelle admission
de bloc respecte sa réserve courante complète. Si l’espace node manque, la
consolidation attend. Une tentative échouée ne peut pas accumuler de nouvelles
copies à chaque reprise.

Le nouveau socle est facturé à la tâche dès le swap. Le crédit transitoire porte
alors uniquement sur les anciens fichiers encore présents à libérer, dans la
limite de la copie remplacée ; il ne masque ni le nouveau socle, ni de nouvelles
écritures, ni `/tmp`. Ce même contrat s’applique aux environnements VM et natifs.

Les guides d’exploitation, le code et les interfaces sont mis à jour par les
changements qui appliquent cette décision.
