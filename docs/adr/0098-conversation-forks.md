# Forker une conversation à partir de ses messages

Décision du 14 décembre 2026.

## Contexte

On peut vouloir essayer deux suites à une même discussion, y compris pendant
un tour. Un événement de la chronologie Cairn ne désigne pas un point de
reprise natif. Une session peut aussi contenir des réponses privées, des outils,
des instructions et des chemins propres à son environnement. Le fork de
thread Codex conserve notamment des outils (voir [ADR-0093](0093-engine-side-questions.md)).
Cairn ne dispose pas d’une opération vérifiée qui transfère une session Codex
ou Claude Code vers un autre environnement en garantissant la coupure choisie,
la suppression de ces données et la réévaluation des accès.

## Décision

La transaction de création lit la conversation active sans l’arrêter. Elle
copie le texte des messages livrés et des réponses terminées, dans l’ordre
affiché, jusqu’à la source de la carte choisie incluse. Sans sélection elle
prend le dernier état validé. Elle refuse une sélection périmée, étrangère
ou sans message copiable. Les identifiants sont neufs.
Une coupure explicite utilise le nom court de la copie dans le titre pour
ne pas dévoiler un sujet plus tardif. Sans coupure, le titre reprend celui
de la source. Une réponse privée
reste masquée. Les brouillons, activités, propositions de plan, questions,
attentes, tâches, messages en file et liens de partage restent dans l’original.

La copie garde l’agent et le projet. Sa création exige le droit d’utiliser
l’agent lui-même, même pour une tâche déléguée. Les accès sont évalués à nouveau. Les restrictions
natives liées aux auteurs, aux plugins et à la délégation restent applicables
au texte importé, même si la source utilisait une machine virtuelle. L’historique importé exclut la provenance personnelle
exclusive requise par [ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md).
Un reçu associe durablement l’UUID de requête à la source, au point demandé
et à la copie. Une répétition ne recrée jamais une copie supprimée.

La première demande démarre une session neuve sur tous les moteurs avec les
réglages courants de l’agent ou ceux choisis à l’envoi. Le transfert de contexte
reprend au plus 200 entrées récentes et 100 000 caractères, avec un extrait de
la première demande en cas de coupure. L’historique affiché reste complet.
Ni session, ni point de reprise, ni fichiers locaux, pièces jointes ou artefacts
ne sont transférés. Le projet est ouvert à nouveau selon sa configuration.
Les effets externes, dont les dépôts distants et les changements système sur
une machine native, restent communs. Supprimer une conversation laisse
l’historique de l’autre intact.
