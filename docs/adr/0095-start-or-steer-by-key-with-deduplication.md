# Démarrer ou orienter par clé, une fois par clé de déduplication

Date : 2026-12-06.

Statut : acceptée, implémentée. Elle précise
[ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md) (« Actions » et « Clé de
conversation »).

## Constat

ADR-0075 veut que chaque action ne fasse qu’une chose : démarrer un agent avec une clé
déjà liée échoue, et l’arbre choisit d’orienter la conversation existante avec
`conversationExists`. Ce choix se fait au moment où le moteur évalue la condition, pas
dans la transaction de l’action. Deux événements qui se chevauchent pour la même clé
(un push sur la branche cible et la mise à jour de la branche source d’une pull
request, deux règles ou deux déclencheurs différents) lisent tous deux « aucune
conversation », et le second démarrage échoue ; ou lisent tous deux « une
conversation », et l’orientent deux fois avec la même information. Une valeur
mémorisée ne règle pas le second cas : sa lecture et son écriture sont aussi séparées
par d’autres actions.

## Décision

`startAgent` garde son comportement par défaut et accepte deux réglages facultatifs,
qui exigent une clé et restent génériques :

- **`ifBound: steer`** : si la clé est déjà liée, l’action envoie son message à cette
  conversation, avec les vérifications de `steerConversation` (accès du créateur à
  l’agent de la conversation, profondeur de chaîne, autorité native, plafond
  horaire). Sinon elle démarre la conversation. Le choix et l’effet ont lieu dans la
  même transaction, comme toute action de conversation. Une conversation qui attend
  une personne (en pause, ou dont le dernier tour a échoué) ne reçoit rien : l’action
  réussit avec `held: true`, sans échouer, pour qu’une boucle sur plusieurs clés
  continue ; la pause reste celle de la personne, qui seule la lève.
- **`deduplicationKey`** : une valeur calculée par la règle (par exemple les deux
  commits d’une pull request). La conversation de la clé reçoit au plus un démarrage
  ou un message par valeur, quelles que soient la règle et le déclenchement qui
  l’envoient. Une répétition est une action réussie sans effet (`duplicate: true`),
  qui ne compte pas dans le plafond de conversations. Une conversation retenue
  n’utilise pas la valeur. Cairn retient les 100 dernières valeurs de chaque
  conversation, supprimées avec elle ou avec ses clés.

Le reste d’ADR-0075 est inchangé : les clés appartiennent au créateur de la règle,
`steerConversation` et le démarrage par défaut échouent toujours sur une conversation
en pause ou dont le dernier tour a échoué, et un autre refus (accès, profondeur,
autorité native, plafond) arrête le déclenchement. Dans l’éditeur complet une règle
Horloge peut utiliser ce démarrage par clé. L’éditeur rapide de programmation
continue à ouvrir une nouvelle conversation à chaque déclenchement.

## Conséquences

- Une seule conversation par clé, même si plusieurs événements arrivent ensemble, et
  un seul message par valeur de déduplication ; une nouvelle valeur atteint la même
  conversation après son tour courant.
- Le web, Android, le MCP public et `cairn_installation` exposent ces réglages par le
  contrat des règles, avec les mêmes contrôles.
- Le plugin GitHub n’ajoute aucun hook synthétique : les règles combinent ses hooks
  natifs et ses outils de lecture des pull requests
  ([GitHub](../PLUGINS.md#github)).
