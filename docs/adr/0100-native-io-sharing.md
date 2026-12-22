# Partager automatiquement le débit du pool natif

Cette décision remplace uniquement les débits fixes de
[l’ADR-0088 sur les répertoires natifs](0088-native-directories-and-direct-vm-images.md).
Une exécution seule sur un pool rapide peut utiliser le débit libre. Plusieurs transferts soutenus
peuvent se partager le plafond collectif de systemd. Une petite lecture
interactive d’une autre exécution rétablit les plafonds individuels sauf si
le contrôleur a déjà mesuré un débit suffisant pour un partage à deux.

## Choix

Le contrôleur observe les services des exécutions et la charge du disque
ainsi que celle du loop en accès direct le cas échéant. Il relève progressivement les limites de débit sollicitées
dans les cgroups du service et de sa slice. Une limite par service couvre tous
ses descendants, même si une exécution lance plusieurs dizaines de lecteurs.
Pour le partage ordinaire, la slice reste à son plafond de protection. Pour
deux ou trois exécutions, le contrôleur divise ce plafond à parts égales
si chacune utilise durablement au moins 60 % de son débit de protection
sur deux intervalles consécutifs. La part dépend du nombre de services,
indépendamment du nombre de processus et de sous-groupes. À partir de quatre
exécutions, cette part ne dépasse plus la protection individuelle.

### Deux exécutions sur un disque rapide

Deux conversations actives qui lisent régulièrement quelques fichiers peuvent
empêcher un transfert de profiter du débit libre. Quand le pool et son support
ont déjà servi le sens demandé à débit élevé, nous autorisons deux services
à dépasser progressivement le plafond collectif. Un petit lecteur conserve
sa limite et réduit le plafond du gros transfert. Deux gros transferts se
partagent le débit à parts égales. Un service qui lit et écrit divise sa part
entre ces deux usages. Le nombre de processus ne donne aucune part supplémentaire.

L’estimation expire par sens. Une part importante effectivement consommée
sur une file calme la renouvelle pour éviter une chute arbitraire au bout
d’une minute. La pression retire le supplément et invalide l’estimation.
L’absence de preuve conserve le partage ordinaire, même si les deux services
démarrent ensemble. Les seuils et limites sont décrits dans le
[guide des nodes natives](../NATIVE-NODES.md#pool-de-répertoires-locaux).

### Lectures et écritures simultanées au partage ordinaire

Les plafonds de lecture et d’écriture sont indépendants. Si un service lit
et que l’autre écrit, ils peuvent emprunter davantage dans leur sens actif.
Le contrôleur apprend la capacité sans lancer de test. Il retient pendant dix
secondes la médiane de trois intervalles consécutifs au-dessus de 256 MiB/s
pour chaque sens en solo. Après deux observations calmes du même partage,
chacun peut obtenir 40 % du débit le plus faible, dans la limite de 256 MiB/s.
Les 20 % restants laissent de la marge aux autres usages du support lorsque
le débit observé est représentatif. Les compteurs du loop et du support
restent nécessaires. Une saturation détectée entre deux décisions peut
suspendre les prêts après deux contrôles courts espacés de 4 ms environ.
Une seule fenêtre peut inclure un retard d’ordonnancement. La réaction
reste immédiate en cas de pression avec au moins quatre requêtes en vol,
ou si l’intervalle entre deux mesures atteint 25 ms.

Une écriture dans `io.max` peut relancer les deux fenêtres du noyau, même
si elle ne change qu’un sens. Au partage maximal, les réapplications du
plafond actif répartissent les requêtes en attente. La slice commune borne
toujours le sens actif. Une slice par exécution, au-dessus du service, borne
séparément le sens opposé à 64 MiB/s avant toute réapplication. La branche
`runner` seule ne couvre pas les conteneurs Docker qui lui sont frères.
Le nom de la slice reprend l’UUID sans tirets pour créer un seul niveau
systemd. Le contrôleur retire les limites temporaires encore à leur valeur
attendue en fin de partage et lors du retour aux protections. L’arrêt ou
la récupération du service retire la slice vide. Les unités antérieures
restent identifiables par leur nom de service inchangé.

Un lot d’écriture tamponnée peut attendre derrière la limite avant même
que `io.stat` signale sa progression. Le passage de `file_writeback` à
16 MiB ou plus permet à une exécution seule d’emprunter le premier palier
pendant une seconde au maximum sur ce seul indice. Ce compteur couvre tous
les périphériques du service. Les hausses du plafond collectif exigent
toujours une progression sur le pool et son disque.
La détection prend au moins
une observation et les requêtes déjà en file peuvent encore retarder un pair.

Un changement d’ordonnanceur seul a dégradé la latence sur support lent en VM.
Réduire la taille maximale des requêtes du loop peut améliorer les mesures,
mais ce réglage peut survivre au détachement et toucher le prochain utilisateur
du périphérique. Le partage ne modifie donc aucun réglage de périphérique.
La borne indépendante de pages sales reste en place.

Le démarrage ne lance aucune charge de mesure. Le contrôleur ne persiste aucune
augmentation dans systemd. En cas de perte du superviseur, `BindsTo` arrête les
services des exécutions. Si seul le processus du contrôleur disparaît, chaque
gardien de bail détecte sa disparition par PID et instant de démarrage et engage
l’arrêt habituel de son exécution sans attendre la prochaine vérification du
superviseur Python. Le démarrage suivant réapplique le budget collectif avant
toute admission. Les quotas, la réservation d’espace et les VM conservent
leurs contrats.

### Changement de support du pool

Systemd enregistre les limites par chemin. Le noyau les applique par numéro
de périphérique. Après un changement de montage, réappliquer le budget au
même chemin peut laisser une seconde limite sur le disque hébergeant le
loop. Le contrôleur interprétait alors l’attente dans le loop comme une
saturation et suspendait les prêts.

Au démarrage sous le verrou du contrôleur, Cairn vérifie que la slice commune
vide déclare uniquement ses deux plafonds sur le chemin du pool. Il capture
les paires historiques de 256 MiB/s sans limite d’IOPS. Après réapplication
et vérification du budget actuel, il retire seulement les paires inchangées
sur le support de l’image identifié par le noyau ou sur un loop détaché.
Une déclaration systemd supplémentaire empêche cette opération. Le nettoyage
ne touche ni aux files des périphériques ni aux autres cgroups et ne nécessite
pas de détruire la slice. Un échec laisse la protection conservatrice en place.
