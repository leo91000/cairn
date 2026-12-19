# La fin d'un tour vaut achèvement ; seul le blocage se déclare

Décision du 19 décembre 2026.

## Contexte

Chaque tour devait se terminer par `report_outcome` avec `completed` ou `blocked`.
Le résultat `completed` ajoutait un badge « Task completed » sous une réponse qui
dit déjà que le travail est fait, et coûtait un appel d'outil à chaque tour.
Il ne servait à aucun tri : « Pour vous » considère déjà comme terminé un tour
réussi sans reprise prévue ([ADR-0094](0094-programmations-as-clock-hook-rules.md)).
Un échec d'exécution, lui, n'a jamais été déclaré par l'agent : Cairn le déduit de
l'état du run (`failed`, `interrupted` ou préparation en erreur).

Le résultat `blocked` reste utile : il fait remonter une conversation démarrée par
une règle ou déléguée dans « Pour vous », et il dit à l'agent demandeur que sa
tâche est coincée.

## Décision

- Un tour qui se termine sans résultat `blocked` vaut achèvement. Les agents ne
  déclarent plus le travail terminé ; ils appellent `report_outcome` seulement
  lorsque le travail est bloqué.
- `report_outcome` accepte toujours `completed`, pour lever un `blocked` déclaré
  plus tôt dans le même tour. Ce résultat explicite retire encore les
  questionnaires en attente.
- Un tour qui finit sans résultat ni attente programmée retire les questionnaires
  posés avant son début, comme le faisait le `completed` obligatoire ; ceux du
  tour lui-même restent en attente. Le début est celui du lancement du tour,
  message ou reprise d'une attente, pas l'heure d'envoi d'un message en file.
  Un tour de plan, qui ne peut pas déclarer de blocage, conserve tout. Un tour
  relancé garde son début, et un blocage déclaré avant la relance continue de
  protéger ces questionnaires.
- Une tâche déléguée terminée sans résultat mais avec une question en attente
  apparaît à l'agent demandeur comme `needs_input`, pas comme terminée.
- Les applications web et Android n'affichent plus de résultat `completed` sous
  la réponse. Un résultat bloqué garde sa raison visible et ses preuves dépliables.
- Les résultats `completed` déjà enregistrés restent lisibles par les outils et
  l'API ; seule leur présentation disparaît.

## Conséquences

- Les preuves d'un travail terminé figurent dans la réponse de l'agent plutôt
  que dans un panneau séparé.
- Un agent qui finit son tour en attendant la réponse à une question déclare
  aussi `blocked`, pour que l'agent demandeur d'une tâche déléguée la voie
  bloquée. Il retire lui-même une question du tour devenue inutile avec
  `withdraw_question`.
- Un agent qui oublie de déclarer un blocage laisse une conversation considérée
  comme terminée : l'instruction du prompt et la description de l'outil insistent
  donc sur le blocage, notamment quand un push, une CI ou une publication
  autorisés n'ont pas abouti.
