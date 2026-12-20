# Partager automatiquement le débit du pool natif

Cette décision remplace uniquement les débits fixes de
[l’ADR-0088 sur les répertoires natifs](0088-native-directories-and-direct-vm-images.md).
Une exécution seule sur un pool rapide peut utiliser le débit libre. Dès que deux
exécutions font des entrées-sorties, y compris une petite lecture interactive,
le contrôleur rétablit les plafonds de protection de systemd.

## Choix

Le contrôleur observe les services des exécutions et la charge du disque
ainsi que celle du loop en accès direct le cas échéant. Il relève progressivement les limites de débit sollicitées
dans les cgroups du service et de sa slice. Une limite par service couvre tous
ses descendants, même si une exécution lance plusieurs dizaines de lecteurs.
Nous acceptons de laisser du débit libre pendant la concurrence pour protéger
les échanges interactifs sur les disques lents. La détection prend au moins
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
