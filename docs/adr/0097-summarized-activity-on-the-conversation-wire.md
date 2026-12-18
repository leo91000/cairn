# L'activité des outils arrive résumée ; le détail se lit à l'ouverture

Date : 2026-12-10.

## Constat

Ouvrir une conversation transférait les événements bruts des outils : sortie des
commandes, diffs, arguments et résultats MCP (jusqu'à 16 KiB par événement), chaque
instantané d'un même appel, et toutes les étapes de chaque sous-agent dans l'historique
de son parent. La fenêtre d'ouverture (100 événements, 256 KiB) se remplissait de
détails repliés à l'écran, et il fallait plusieurs allers-retours pour remplir un écran.
T3 Code, rapide à l'ouverture, retire ces corps à la frontière du wire et les lit au clic.

## Décision

La projection reste côté serveur, à la lecture (`crates/installation/src/live/wire.rs`) :
les événements stockés et le MCP `read_run_history`/`get_run` sont inchangés.

- Un appel arrive résumé (`detail_omitted`), avec son dernier instantané seulement et son
  heure de début (`started_at`). Le lecteur lit l'événement complet par `event-content`
  quand on ouvre l'appel, et le relit à chaque instantané tant qu'il est ouvert et en cours.
- Les étapes d'un sous-agent restent hors de l'historique du parent, sauf sa dernière étape
  et son dernier message. Elles se lisent à l'ouverture par `activity` (index `events_steps`,
  schéma 44).
- La fenêtre d'ouverture et les pages anciennes replient les séries d'au moins trois appels
  terminés que suivent la fin du tour ou le message suivant de la personne en un événement
  `activity.folded`, déplié par `activity`.
- La fenêtre d'ouverture remonte jusqu'à cinq messages de la personne ou 300 événements résumés.
- `GET /api/chats/{id}/opening` permet de lire une conversation à l'avance (survol d'une
  ligne du Fil sur le web, appui ou voisins du pager sur Android).

Le web et Android construisent leurs lignes depuis le résumé ; le MCP public et
`cairn_installation` lisent les mêmes pages avec `read_run_activity`. Les copies locales
antérieures, qui contiennent les événements complets, sont abandonnées.

## Conséquences

- Ouvrir un appel, un sous-agent ou une série repliée demande une lecture réseau.
- Une conversation outillée s'ouvre sur quelques kilo-octets ; un test de budget
  (`live/read_tests.rs`) échoue si la fenêtre ou une page ancienne dépasse son budget.
- Une étape d'un sous-agent imbriqué peut arriver sans son parent dans l'historique ; les
  lecteurs l'ignorent et la retrouvent en ouvrant le sous-agent.
