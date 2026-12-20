# Android 0.6.0 / web parity

## Réponses en direct

Dans les deux lecteurs, les titres rythment la réponse et les colonnes d’un tableau
gardent leur largeur quand une ligne arrive. Le texte ajouté à un paragraphe
apparaît en fondu, sans rejouer l’animation du texte déjà lu, y compris quand un
lien ou une emphase se ferme autour de mots déjà affichés. Le web respecte
la préférence de réduction des animations et Android le réglage des animations
système. L’historique chargé s’affiche directement.

Les tableaux des réponses gardent leurs en-têtes et leur première colonne
pendant le défilement, avec un dégradé aux bords quand il reste des colonnes.
Une première colonne qui occuperait 60 % ou plus de la largeur visible défile
avec les autres, sur les deux plateformes. Quand elle reste fixe, le web la
détache d’une ombre et Android d’un dégradé qui commence après elle.
Un tableau en cours d’écriture apparaît avec son en-tête et sa première ligne
complète : ses barres verticales ne s’affichent jamais comme un paragraphe.
Les lignes suivantes apparaissent une fois terminées, jamais à moitié remplies.
Cette retenue concerne les tableaux de premier niveau qui commencent par `|`, la
forme produite par les agents ; un tableau cité ou sans barre initiale s’affiche
tel qu’il arrive, comme avant. Un marqueur de bloc seul en fin de flux (`-`, `#`,
`=`, `>`, ou un numéro avant son point) attend la suite de sa ligne, et un texte
entre crochets n’apparaît qu’une fois qu’on sait s’il s’agit d’un lien, y compris
dans du gras ou une liste imbriquée. Les emphases ouvertes (`*`, `_`, `**`, `__`,
`***`, `~~`) sont fermées provisoirement, dans l’ordre inverse de leur ouverture,
y compris autour de code inline ; un caractère échappé laisse la ligne telle
quelle. Un mot qui commence par `_` ou `*` en fin de flux (`_config.yml`) passe
donc en italique jusqu’à la fin de sa ligne. Une image attend son adresse
complète, une case à cocher vide son texte, et une clôture de bloc de code
coupée entre deux fragments n’ajoute pas de ligne au code. Comme en Markdown, une emphase
ou un lien s’ouvre aussi après une ponctuation Unicode, un emoji ou du texte
chinois, japonais ou coréen, et une adresse nue reste un lien automatique. Après
une autre ponctuation ASCII, seule une paire (`**GET**/**POST**`) devant une lettre
ou un chiffre s’ouvre, jamais après une parenthèse ou un crochet fermant : un
calcul, un chemin ou une expression régulière (`(a+b)**2`, `src/*.ts`, `a.*b`)
reste littéral pendant l’écriture.
Un filet espacé (`* * *`) et une définition de lien (`[1]:`) attendent leur suite,
et une image attend sa fin même si son texte contient un lien. Seule la dernière
ligne est provisoire : une emphase ou un lien qui continue après un simple retour
à la ligne, un libellé de lien qui contient lui-même des crochets et un `~` seul,
souvent lu « environ », s’affichent tels qu’ils arrivent jusqu’à leur fermeture.
Les cellules gardent gras, italique, code et texte barré ; un `<br>` y passe à la
ligne et reste un retour à la ligne dans le CSV, le HTML copié et `read_chat_content`.
La largeur de départ tient compte des titres et de la première ligne, comme après
rechargement. Sur un écran étroit, une limite de colonne tombe sur le bord droit.
On peut surligner une ligne (au survol aussi sur le web), sélectionner le texte
des cellules et demander à côté, agrandir le tableau en portrait ou en paysage et
copier les données courantes. La copie fournit du CSV en texte et un tableau HTML,
que les tableurs collent en cellules. Dans le tableau agrandi, les liens suivent
le même traitement que dans la réponse. Le MCP public et `cairn_installation`
acceptent le même index de tableau dans `read_chat_content` avec le droit de lecture.
La copie protège les champs qui pourraient être lus comme des formules ; les
nombres signés et le tiret seul restent des valeurs.

Le panneau de conversation s’ouvre depuis l’en-tête, y compris en plein écran.
Sur le web, la carte flotte à droite, centrée verticalement. L’en-tête conserve
toute sa largeur. Au-delà de 1 200 px de large et à partir de 520 px de haut,
la carte reste fixe quand le fil défile. Sur un écran plus petit ou en plein
écran, elle se ferme à la sélection d’un message. Android utilise une feuille
Material flottante et animée.

Les deux clients affichent le projet, les sous-agents actifs et les trois
artifacts les plus récents, avec accès à la galerie complète. Sur téléphone,
les deux clients regroupent les sous-agents uniquement si les onglets donnent
accès à toute l’équipe. Les tâches déléguées et les équipes distinctes gardent
des accès individuels. Le propriétaire
peut ouvrir les réglages de la node depuis le panneau et demander un déplacement
si une destination est disponible. La liste des messages est repliée par défaut.
Elle regroupe les messages par jour, du plus récent au plus ancien. Le filtre
porte sur les messages chargés et on peut charger la suite. Pour une origine
GitHub reconnue, VS Code Web ouvre le dépôt distant. Les modifications locales
de l’agent restent dans son espace de travail.

Les deux clients émettent `conversation_panel_opened`, `conversation_prompt_selected`
et `project_editor_opened` sans contenu. Les contrats restent inchangés. Le MCP
public et `cairn_installation` exposent déjà les cartes de `read_chat_timeline`,
les fichiers publiés, le projet, `get_conversation_placement`,
`configure_conversation_placement` et `move_to_node` selon les autorisations.

Après une remontée dans le fil, la flèche indique le nombre de nouvelles
lignes non vides des réponses, indépendamment des retours visuels à la ligne.
Le flux de révisions du même outil donne le texte et la position des ajouts.

Le lecteur adoucit les petits déplacements et masque les délimiteurs Markdown
inachevés en fin de réponse. À la fin du flux il relit le texte original.
Sur le web, la conversation défile sous la zone de saisie translucide, floutée
et estompée vers le bas. Sur Android 12 et les versions suivantes, le bas du
fil au repos défile sous la capsule avec un flou. Les versions antérieures
gardent un fond opaque. Les actions de message restent
accessibles au toucher. Le changement d’étape se fait en fondu.

Un lien HTTP ou HTTPS court avec un libellé simple, seul dans son paragraphe,
apparaît en pastille, une fois le paragraphe suivi d’autre contenu ou la réponse
terminée : pendant l’écriture, le dernier paragraphe reste un lien simple. Les liens intégrés aux phrases et les fichiers Cairn
gardent leur présentation. En remontant dans le fil, un point sur la flèche de
retour signale que la réponse continue.

Les blocs de code délimités au premier niveau portent le nom du langage et
permettent de copier le code affiché sans les délimiteurs. Le web utilise
highlight.js et Android applique une coloration légère au texte monospace
sélectionnable avec le lexeur natif de l’éditeur de règles, adapté aux
commentaires et chaînes du langage indiqué (`#` en Python ou shell, `--` en SQL).
Le fondu d’arrivée part de la couleur propre du texte (lien, citation, code).
Les diagrammes et les aperçus de données structurées conservent leurs
commandes dédiées. Comme pour la copie du message, le presse-papiers est local.
Le texte placé autour des blocs `cairn-ui` utilise ce même lecteur ; seule sa
dernière partie est traitée comme en cours d’écriture.
Les agents autorisés retrouvent le Markdown de la réponse avec
`read_chat_timeline` et, en cas de troncature, `read_chat_content` dans
le MCP public et dans `cairn_installation`. Les droits restent inchangés.

## Attente compacte

Sur le web et Android, les attentes groupées indiquent le nombre de résultats reçus,
la dernière tâche attendue ou une erreur, et l’heure limite. Toucher le résumé
ouvre la liste, le motif et les détails des commandes. Le bouton de pause reste
indépendant. Un nom de travail indisponible est remplacé par un identifiant court.

Les liens GitHub ouvrent la PR ou l’exécution Actions suivie dans un nouvel onglet
sur le web et dans l’application choisie par Android. Pour un workflow, une PR
associée apparaît si GitHub en indique une seule dans le dépôt. Les deux outils
MCP lisent les mêmes libellés, identifiants et dépôts autorisés dans
`get_chat` (`chat.execution.wakeup`), sans nouvelle autorisation.

## Lecteur des fichiers de conversation

Une image, une vidéo, un enregistrement audio, un PDF, une page HTML, un
tableau, un document Markdown, du code ou un fichier à télécharger s’ouvre
au centre de l’écran. La grille permet de retrouver un fichier et le bandeau
inférieur de changer de fichier sans retourner dans la conversation. La grille
Android du lecteur suit la sélection et l’ordre du panneau de départ. Le web
regroupe les dernières versions et garde le sélecteur de versions dans le lecteur.

Sur une image, pincer ou toucher deux fois agrandit la zone visée. Un doigt
déplace ensuite l’image. À l’échelle initiale, le balayage horizontal change de
fichier et le balayage vers le bas ferme le lecteur. Un toucher masque ou
rétablit les commandes. Le web propose aussi la molette, les flèches du clavier,
+ et −, et la touche 0 pour ajuster. Android utilise les mêmes gestes de zoom
pour la page PDF. Le web garde les commandes de zoom de PDF.js.

Les pages HTML publiées s’exécutent avec leurs scripts. Le web les isole sur le
domaine `CAIRN_BEACON_USERCONTENT_ORIGIN` (voir
[pages HTML](../../../docs/DELIVERABLES.md#html-pages)) ; sans ce réglage, il les
affiche sans script ni réseau. Android n’a pas besoin de ce domaine : la WebView
sert la page elle-même avec la politique de contenu du chargeur web en en-tête
(origine opaque, ressources HTTPS, ni cadre chargeant une autre adresse ni envoi de formulaire),
sans pont JavaScript, cookies, stockage, fichiers ni navigation de la page
principale ; un rechargement la sert à nouveau, ancres comprises, sauf après un changement d’adresse par `history.pushState` (comme sur le web). Un lien vers une autre adresse ne fait rien sur Android, alors que le web l’ouvre dans le cadre de la page. Android exécute ces pages même
sans le réglage Beacon, uniquement dans le lecteur de livrables et pour la page
ouverte : les pièces jointes HTML restent sans script. Les images SVG restent sans
script ni réseau sur les deux plateformes. Sur Android, si le
processus de rendu est arrêté, le lecteur propose de réessayer et laisse
la source et l’enregistrement accessibles. Les fichiers HTML au-delà de 1 Mo
sur Android ou de 512 Ko sur le web se téléchargent pour une lecture complète.
La vue source HTML permet de copier le texte original. Sur Android, au-delà
de 320 000 unités UTF-16, le lecteur propose d’enregistrer le fichier pour
éviter de dépasser les limites du presse-papiers.

Ces interactions sont locales. Le MCP public et `cairn_installation` exposent
déjà les versions et les octets via `list_chat_artifacts` et
`read_chat_artifact`. Le partage et la suppression conservent leurs droits.

## Réponses interactives

Dans une réponse d’agent, les blocs `cairn-ui` utilisent le même évaluateur
borné sur Android, le web et les outils MCP. Android dessine les contrôles
en Compose et les graphiques sur un Canvas accompagné d’un tableau lisible.
Seul le programme empaqueté avec l’application tourne dans QuickJS. Les
messages, les données et les choix lui parviennent comme des valeurs JSON.
Les fichiers, les citations et les liens gardent les lecteurs Markdown
existants. La rédaction d’un suivi ne déclenche aucun envoi.

Un bloc ouvert pendant la diffusion attend sa fermeture. Une nouvelle
révision de la carte conserve les modifications locales compatibles grâce
aux identifiants de carte, de bloc et de champ. Si le nouveau document les
refuse, l’application signale leur réinitialisation. Un nouveau message
commence avec ses propres valeurs. Sur Android le modèle de vue garde en
mémoire les 32 derniers brouillons interactifs, y compris après rotation
ou recyclage de la ligne. Un changement d’installation ou de compte efface
ce cache. Le Web conserve les choix tant que le bloc reste monté.
Le mode texte seul s’applique à toutes les réponses sur l’appareil.
L’interaction ou la prise de focus d’un contrôle suspend le suivi automatique
des nouvelles lignes. « Copier le message » copie le texte d’origine avec les
résumés des blocs, sans inclure les choix ou les valeurs saisis localement.
« Voir la source » conserve le document d’origine.

Le tableau mobile fait défiler ses colonnes et ouvre les détails de la ligne
dans la largeur du téléphone. Une pression sur un en-tête change le tri.
« Ajouter au brouillon » ajoute un résumé modifiable au texte déjà saisi.
Le bouton disparaît en lecture seule ou pendant la modification d’un
message en attente. Un format inconnu conserve le résumé et la source.

`InteractiveReplyDeviceTest` rejoue les exemples communs et vérifie le
rendu à 320 dp, les modifications pendant la diffusion et la sélection
de lignes. `ReplyDraftsTest` vérifie la séparation des brouillons.

### Décisions et exploration de données

Les deux applications conservent les valeurs locales quand une réponse est
agrandie, ouverte dans un dialogue ou réduite. On peut annuler, rétablir,
comparer trois scénarios et reprendre une copie. Les champs répétables, les
étapes conditionnelles, le classement et les galeries utilisent le même document
que le MCP. Android utilise des champs avec indications et suggestions, le web
ajoute les sélecteurs du navigateur pour les dates, les heures et les couleurs.
Les fuseaux sont des décalages UTC fixes. La révision désigne le contenu
présenté et ne donne aucun droit.

Les tableaux, graphiques et diagrammes proposent une sélection par ligne,
une plage et des contrôles accessibles. Le web dessine en SVG et Android
sur Canvas. Le détail reste lisible dans le tableau. La validation d’une
grille reste locale. La revue de correctifs, les journaux, les régions d’image,
les pages et les extraits temporels préparent une question. Une région
annote le fichier original et ne masque pas les autres pixels. Seul un geste
explicite ajoute une pièce jointe au brouillon.

Les choix de ressources et les données CSV ou JSON proviennent d’un
instantané construit par l’installation après contrôle des droits. Le texte de
l’agent est séparé du statut de la conversation et des reçus. Un questionnaire
actif s’ouvre dans le formulaire Cairn avec son commentaire proposé. Il faut
toujours vérifier et envoyer la réponse. Les actions de brouillon, de fork et
d’envoi conservent leurs contrôles habituels. Les outils utilisent
`preview_interactive_reply`, les lectures autorisées et les commandes de
question et de conversation existantes.

Les exports CSV et JSON et la copie Markdown restent locaux. Android écrit
le PDF dans le document choisi, le web utilise la boîte de dialogue
d’impression. Le banc d’essai du dépôt est un outil de développement web.
Le corpus, les tests Compose sur appareil et les parcours Playwright couvrent
les mêmes calculs et les principaux gestes.

### Cartes, traces et automates

Les nœuds `map`, `trace` et `machine` partagent le calcul de `reply.js` :
couches, mesure de distance, zoom 1×, 2× et 4×, déplacement, mode cascade ou
flammes, détail de la source et des journaux, transitions déclarées. Le web
dessine en SVG, Android sur Canvas. La lecture automatique ne démarre que sur
un geste explicite et s’arrête quand le bloc sort de l’écran : le web suit
`IntersectionObserver` et la visibilité de la page, Android le cycle de vie et
la position du composant. Elle est désactivée avec `prefers-reduced-motion`
sur le web et quand `ValueAnimator.areAnimatorsEnabled()` est faux sur
Android, qui affiche alors « Animations réduites · Avance manuelle ». Les
libellés des contrôles sont en anglais sur le web et en français sur Android.
Chaque filtre de couche porte la pastille de couleur de ses marques, et le
cadre annonce ses raccourcis clavier (Entrée, Espace, plus et moins, flèches)
comme le groupe étiqueté du web, et ne les prend que lorsqu’il a lui-même le
focus, comme `@keydown.self`. Une région cède le toucher au point ou au
tracé qu’elle contient, comme le dessus du SVG sur le web. Une épingle se
touche là où elle est dessinée, sur sa tête au-dessus du point comme sur son
étiquette en dessous, avec une marge de 8 dp, comme les éléments HTML des
épingles du web ; entre deux épingles, la plus proche l’emporte, puis celle
du dessus. Zoomée, une trace ne se déplace qu’à gauche et à droite, sans
boutons Haut et Bas ni flèches verticales, comme sur le web. La pastille 📏 arrondit la distance (au kilomètre dès 100 km, sinon au dixième) sur les deux
plateformes, Android avec une virgule décimale ; la légende du programme emploie le même arrondi
avec un point décimal (sans locale).
L’automate n’a pas de liste : ses boutons nomment les états suivants.
`InteractiveReplyDeviceTest` couvre la sélection, la mesure, les couches, le
zoom, le détail d’une trace et les transitions, et l’avis d’animations réduites
quand l’appareil les désactive. Le parcours Playwright de `chat-rendering`
couvre en plus la lecture automatique et `prefers-reduced-motion`.

### Espace de travail d’un bloc

Un bloc doté d’un identifiant propose **Espace de travail** hors diffusion.
Android exécute dans QuickJS le programme fixe `workspace.js` partagé avec le
web, dans le même contexte que l’évaluateur qu’il reçoit comme rappel
`interactive`. Il en dessine la vue (texte sélectionnable, boutons et champs
bornés) et n’exécute que ses effets prévus : `read_reply_workspace` ou
`manage_reply_workspace`, une seule demande à la fois par bloc, la copie
d’un lien `…/chats/{id}?block={bloc}` et la restauration des valeurs et
scénarios compatibles. Une erreur Cairn garde son statut HTTP ; une coupure
ou un relais sans confirmation laisse le résultat inconnu, à vérifier avant
toute nouvelle écriture. Les rafraîchissements n’ont lieu que si le panneau
est visible et l’écran actif, sans minuteries cumulées ; une saisie, un
changement du bloc ou la lecture ne repoussent pas l’échéance. Seule une
demande en cours affiche « En attente de Cairn… » et désactive les boutons,
comme `aria-busy` et `aria-disabled` sur le web (où les boutons restent focalisables
pendant la demande pour ne pas perdre le focus clavier) ; la pastille ne pulse pas, comme sur le web, et
garde ainsi son contraste. Comme les régions `aria-live` toujours montées du
web, deux régions annoncées restent composées en permanence (1 dp, sans
quoi TalkBack n’annonce pas un nœud qui apparaît avec son texte) et masquées à
l’accessibilité tant qu’elles sont vides pour éviter un arrêt de TalkBack : l’une
annonce l’attente, l’autre la ligne de message du programme quand elle change
(« Enregistré », un refus, un conflit), suivie après une réponse perdue de
l’avis « Résultat inconnu… » qui précède le bouton de vérification. Une ligne
de danger, une erreur ou un résultat inconnu est annoncé de façon assertive,
les autres résultats et avertissements poliment ; l’état d’ouverture du
panneau ne dit rien. Android y ajoute l’avis « Espace de travail
indisponible ». Un
rafraîchissement est sauté tant qu’une évaluation tourne. Une action de la
personne qui arrive pendant un rafraîchissement ou l’ouverture attend la fin de
cette évaluation, et de la demande qu’elle lance, puis s’exécute : aucune
pression n’est perdue à cause d’un rafraîchissement. Une seconde pression
pendant une action en cours reste ignorée. Le web évalue de façon synchrone et
n’a pas ce cas. Chaque section de la vue (carte, onglets, rangée de boutons,
champ, ligne) a une clé tirée de son contenu et non de sa position, comme les
clés du web : un champ garde sa saisie, son focus et le clavier quand des cartes
apparaissent au-dessus de lui, par exemple « Ma vue enregistrée » et la
comparaison après la première sauvegarde automatique.

Le modèle reste dans le modèle de vue pendant le défilement, l’agrandissement
et la rotation. Comme sur le web, au plus 32 modèles restent en mémoire : le
plus ancien qui n’est ni affiché ni occupé part, même ouvert. Android limite
chaque évaluation à 2 s et 32 Mio ; au-delà, le panneau l’indique et propose
de réessayer, comme le web quand le programme échoue. Le web n’a pas cette limite.
Seule une écriture qui porte un identifiant de requête laisse, après une réponse
illisible, une requête à vérifier ; un reçu ou la politique se revérifient d’eux-mêmes.
Fermer l’app abandonne les modèles avant d’annuler leurs demandes : une écriture
en cours ne laisse pas de requête à vérifier, comme sur le web. Différence :
changer d’installation ou de compte sur Android abandonne aussi les modèles en
mémoire, sans requête à vérifier ; le web garde les siens par installation
jusqu’à la déconnexion. Quand une conversation est supprimée ou quitte la
liste, ses modèles s’arrêtent et ses instantanés sont effacés pour tous les
comptes de l’installation ; comme `dispose(true)` du web, un panneau ouvert
reste affiché avec « Cette conversation n’est plus disponible. », sans
bouton, champ ni demande, et un panneau fermé disparaît. Le refermer puis le
rouvrir repart d’un modèle neuf, comme un panneau remonté sur le web. Le dernier modèle reçu est chiffré sur l’appareil par
installation, compte, rôle, conversation, message, bloc et révision, dans la
limite de 256 Kio par instantané (en octets UTF-8 ; le web compte des
caractères UTF-16). Android en garde au plus 64,
le web s’en remet au quota du navigateur et garde sa copie en clair dans le
stockage local. Il est rouvert comme
instantané ancien hors ligne. Une écriture au résultat inconnu y reste
jusqu’à la réponse suivante, pour être vérifiée après un redémarrage. Un
panneau rouvert redemande la liste tant que sa copie est ancienne, absente ou
révoquée, comme sur le web ; une modification du bloc ne fait que redessiner
le panneau. Un panneau ouvert le reste sur une nouvelle révision du bloc.
Une révocation, une nouvelle révision ou la déconnexion efface l’instantané ;
il expire après sept jours. Android passe `fr` au
programme et l’affiche en français. Le lien copié ouvre le bloc sur le web, dans le dernier message qui porte cet
identifiant ;
Android n’intercepte pas encore ces liens. `ReplyWorkspaceTest` évalue le
programme empaqueté avec Node, faute de QuickJS sur la JVM, et vérifie les
demandes, les échecs, la double pression, une pression pendant un
rafraîchissement, les rafraîchissements, le focus d’un champ quand des cartes
apparaissent au-dessus, la partition et la suppression des instantanés (dans un dossier non chiffré),
l’éviction et la restauration, les régions annoncées (attente, réussite polie,
résultat inconnu assertif), la fermeture de l’app pendant une écriture (par le
modèle de vue) et la conversation qui quitte la liste. Le chiffrement par Keystore, la limite de
taille et l’effacement à la déconnexion n’ont pas de test automatisé.


### Langage visuel commun (2026-12-19)

Les deux applications dessinent les blocs interactifs et leur espace de travail avec les
mêmes repères : cinq tons doux (ciel, menthe, soleil, pêche, lilas ; `warn` donne
soleil, `info` lilas, `danger` pêche) en clair et en sombre, la même suite de couleurs
pour les séries, les couches de carte, la profondeur des traces et les avatars, des
cartes arrondies, des pastilles, des bulles de discussion (initiales ou 🤖, couleur
stable par auteur, décision en menthe ; les initiales sont les deux premiers points de
code du dernier segment et la couleur vient de la même empreinte non signée sur 32 bits
que `avatar` du web, vérifiées par `ReplyAvatarTest`) et des boutons principaux « 3D ». Android lit
les attributs `style`, `tone`, `icon`, `card`, `who`, `meta` et `selected` émis par
`workspace.js` ; les onglets n’ont plus de préfixe « • » et gardent l’état `selected`
(le web garde `aria-current`). Les icônes emoji sont décoratives : `aria-hidden` sur
le web, exclues de la sémantique sur Android, si bien que le nom accessible reste le
texte. La carte (fond d’eau et de terres décoratif, épingles, tracés en pointillés,
régions translucides), la cascade des traces et le flux d’états de l’automate sont
dessinés sur Canvas, le web en SVG et HTML. Les animations (pression des boutons,
valeurs qui « sautent », onglet choisi, chevrons, halo pulsé de l’état courant)
disparaissent quand `ValueAnimator.areAnimatorsEnabled()` est faux, comme avec
`prefers-reduced-motion` sur le web.

En clair, le corail, la menthe et le soleil de la suite sont plus foncés (`#b4501f`,
`#24845a`, `#8a6a0c`) pour garder un contraste de 3:1 sur les fonds et l’eau de la
carte, avec un texte blanc sur chaque série ; en sombre, le lilas passe à `#a593f0`
(encre `#16151d`) pour garder au moins 3:1 sur la terre sombre de la carte, tandis que
corail, menthe et soleil gardent `#e8743b`, `#2f9e6a` et `#d9a21b`. Les séries d’un graphique prennent sept couleurs dans l’ordre (marine,
corail, menthe, lilas, soleil, sarcelle `#0f7a82`/`#2fb3b5`, rose `#b8336f`/`#e86a9e`,
alors que les couches de carte et les avatars gardent les cinq premières) ; seuls la ligne cible, les pas
négatifs d’une cascade et le chemin critique d’un calendrier, d’une chronologie ou
d’un Gantt gardent la couleur de danger, et les repères sont atténués
(`plotPaint`, vérifié par `ReplyPlotPaintTest`). Un filtre de couche ou de série
désactivé est barré et atténué, en plus de son état non coché pour TalkBack
(`aria-pressed="false"` sur le web). Le halo de sélection est un ambre foncé
`#a35f00` en clair, à au moins 3:1 sur la surface, l’encart et l’eau de la carte, et
`#f5b84a` en sombre : il entoure l’étiquette de l’épingle choisie, la barre de trace,
la région ou le tracé choisi et la ligne choisie de la liste, qui porte aussi une
coche ✓ (décorative) et une barre épaisse côté début, comme sur le web. Les boutons
principaux sont marine en clair et `#2f6ec7` avec un texte blanc en sombre, où la
marque pâle se lirait comme désactivée ; un segment choisi est blanc en clair et
marine `#21354c` en sombre, comme le web. L’icône du bloc vient de son premier nœud significatif, après les mises en
page, titres, textes et séparateurs, avec la même table que `replyIcon` du web (une case
à cocher donne 📝, une table avec graphique 📈, une galerie 🖼). Hors avertissement, un
badge est ciel et un encadré lilas avec 💡. Dans l’espace de travail, un premier élément
`status` hors carte (« Enregistré », « Règles appliquées ») s’affiche en pastille dans
l’en-tête ; la carte « Ma vue enregistrée » porte une bordure en pointillés sur les deux
plateformes ; un commentaire résolu garde la bulle neutre avec une bordure menthe. Les
choix uniques en segments (champ `segmented`, présentation d’une galerie, mode d’une
trace, niveaux de zoom `1×`/`2×`/`4×`) sont des boutons radio pour TalkBack, et seuls les onglets de l’espace de travail
et du nœud `tabs` sont des onglets ; le web y emploie des boutons radio (champ), une
liste déroulante (galerie) et `aria-pressed` (mode de trace et zoom). Les barres de progression
(`bar`, `progress`) annoncent leur valeur entre 0 et le maximum. Android relit le réglage
des animations à chaque retour au premier plan.

Différences voulues : Android ignore l’attribut `title` (instant exact en infobulle) ;
un filtre désactivé garde le fond de surface (le web passe au fond de survol) et un
bouton principal désactivé reste à 45 % d’opacité (le web passe au fond de survol avec
un texte atténué) ;
les titres utilisent Manrope 700, seule graisse embarquée ; les boutons ronds de
déplacement de la carte portent leur nom (« Gauche », « Droite », « Haut », « Bas »)
en description de contenu ; le champ d’un `slider` passe sous sa piste dans une
colonne étroite ; l’en-tête de l’espace de travail rappelle « Bloc · identifiant » ;
dans un nœud `steps`, « Précédent » et « Suivant » occupent la première ligne, les points
et « Étape n / m » passent dessous pour ne jamais être écrasés à 320 dp (le web les met
entre les boutons et passe à la ligne). Comme sur le web, seul le bouton qui mène à la
revue (« Vérifier », « Review ») est principal ; « Suivant » reste secondaire.

## Fork de conversation

Sous chaque message, **Copier le message** copie le texte et **Forker à
partir de ce message** présélectionne la coupure. Android affiche les actions
en permanence, comme le web tactile. Sur Android, les icônes de 16 dp
occupent chacune 32 × 32 dp et Compose étend la zone tactile autour de
chaque bouton. À la souris et au clavier, les actions
apparaissent au survol ou à la prise de focus. La copie locale utilise le
même texte que les lectures MCP de la chronologie.

Dans les options, **Forker** sur Android et **Fork conversation** sur le web
ouvrent un sélecteur natif des messages chargés. Le choix par défaut inclut
le dernier échange disponible. Les deux clients ouvrent la copie indépendante
et utilisent la même opération et les mêmes droits que dans [ADR-0098](../../../docs/adr/0098-conversation-forks.md).

## Sessions Live

Le propriétaire ouvre les sessions depuis les options de la conversation sur
les deux plateformes. Beacon gère les sessions des installations connectées.
Les deux interfaces distinguent le navigateur privé hébergé par Beacon du
navigateur de test sur le nœud. Elles indiquent quand Live est indisponible
sur Beacon. La liste, l’ouverture, l’arrêt, le partage temporaire
d’un aperçu web et la révocation sont disponibles dans les deux applications.
Le web ouvre un onglet et Android ouvre le navigateur système pour conserver
les origines isolées. Les gestes et la prise de contrôle se font dans ce
lecteur commun. Android propose l’installation d’un APK depuis les options
du fichier avec confirmation système. Le web propose son téléchargement.
La variante Preview se met à jour depuis les APK de la conversation et
n’affiche pas les mises à jour réservées à la version stable.
Les tests de `tests/e2e/deliverables.spec.ts` et `ArtifactPreviewDeviceTest`
couvrent l’ouverture, le partage, la révocation et l’arrêt avec un relais
simulé. Le test Android intercepte aussi la demande d’installation pour
vérifier le type de fichier et le droit de lecture accordé à l’installateur.
Voir [Cairn Live](../../../docs/LIVE.md).

## Médias dans les réponses des agents (2026-12-12)

Les deux applications résolvent `![description](artifact:<id>)` parmi les
versions de la conversation sur l’installation active. Un clic ouvre le
fichier. Une version supprimée ou inconnue reste signalée comme indisponible.
Le web lit aussi les vidéos sur place et remplace les images externes en
échec par des liens. Android affiche la vignette vidéo disponible et ouvre le
lecteur natif au toucher. Pour limiter les téléchargements, Android affiche
un bouton si une image sans vignette dépasse 10 Mio ou utilise le format SVG.
Les images externes restent des liens sur Android. Dans un tableau, Android
conserve les descriptions dans les cellules et affiche les aperçus juste en
dessous, dans l’ordre de lecture.

## Suppression des artifacts (2026-12-12)

Le propriétaire peut supprimer un ou plusieurs fichiers ou vider les artifacts
de la conversation. La confirmation précise que toutes les versions et les liens
publics disparaissent. Sur le web, **Select files** et **Clear artifacts** sont
dans la galerie, avec une corbeille dans le lecteur. Sur Android, **Sélectionner**
puis **Supprimer** permet de retirer un ou plusieurs fichiers dans la grille.
**Vider les artifacts** inclut aussi les fichiers masqués par la recherche.
Les anciens liens dans les messages signalent une indisponibilité sur les deux
plateformes. La conversation et ses pièces jointes restent accessibles.

## Conversations sans journal des exécutions (2026-12-11)

Le journal des exécutions (`RunsScreen`, `/runs`, `/run/{id}`) et l’action « Nettoyer le worktree » (`cleanupRun`, `workspaceCleanedAt`) sont retirés du web et d’Android : les exécutions font désormais partie intégrante des conversations (`Chat.execution`, `ChatEvent`, `/api/chats/{chatId}/artifacts/{id}`, `POST /api/chats/{chatId}/activity` avec `ReadChatActivityInput` / `ChatActivityPage`, et format de cache local 5 sur Android). Les entrées « Journal des exécutions » disparaissent de **Réglages** et de la recherche de réglages, ainsi que « Voir l’exécution » du menu d’une conversation. Les détails techniques de l’exécution (compte utilisé, durée et horodatages, mode d’accès/isolation/limite de temps, commits de départ, skills figés, usage, chemin d’espace de travail, identifiants de conversation et de session) rejoignent les détails de la conversation : le web les ouvre dans une feuille dédiée (**Technical details**), tandis qu’Android les présente nativement dans une section repliable **Détails techniques** au sein de **Détails de la conversation**. Les comptes actifs (**Connexions**) et les réservations exclusives (**Nodes**) ouvrent directement la conversation correspondante (`activeChatIds`, `ownerChatId`, `pausedChatIds`), et les cartes d’attente conservent uniquement `task_finished` (sans `run_finished`). Le MCP public et `cairn_installation` exposent les opérations centrées sur les conversations correspondantes avec les mêmes contrôles d’autorisation.

## Superviseur natif incompatible (2026-12-11)

Dans **Nodes**, la ligne web et la carte Android indiquent directement que le
superviseur ne peut pas installer la version proposée. La consigne est en anglais
sur le web et en français sur Android. Relancez la commande d’installation affichée
par le manager, puis redémarrez `cairn-native-node` lorsque le node est inactif.
Une machine hors ligne conserve ce diagnostic dans ses détails.

## Summarized activity and read-ahead opening (2026-12-10)

Conversations receive tool calls as summaries: a command keeps its
command line, status, exit code and last line of output; a file change its paths and
the lines it adds and removes; a tool call its name and outcome. Both apps render a collapsed step from the summary
alone. Opening a step reads its whole event through the chunked event-content read
and shows the output, diff, arguments or result, after a short loading state, with
**Réessayer** when the read fails. Details read once are kept for the open
conversation. While an opened call still runs, its details are read again as newer
snapshots arrive (at most every 500 ms, letting a read under way finish); the web shows a collapsed call's last output line and size; Android shows them once the step opens, its working indicator naming the running step. A call's start time is its first snapshot (`started_at`), which a summary
may have replaced.

A subagent's steps are no longer part of the conversation history: the history
carries its latest step, which names what it does, and its latest message. Its
steps load when its activity opens (web panel, Android sheet), from
`POST /api/chats/{chatId}/activity` with the subagent's item IDs, and follow it every 2 seconds while
it works, every 10 seconds after a failed read, which shows under the steps already read. Nested subagents appear among these steps and open the same way. Before
its steps load, the engine's tool-use count stands for their number. A step of a
subagent outside the loaded history stays out of the agent's own timeline; an
orphaned subagent message remains readable.

Older pages and the opening window fold each run of at least three finished calls
of an ended turn into one row: **N actions** with what they did
(« 3 commandes · 1 modification de fichier »), counting as one row of its activity
group. Opening it reads the calls and puts them in its place; they are saved with
the conversation like a loaded page. Expanded and collapsed details stay
unrendered until opened on both platforms (Android lists lazily; the web skips
off-screen layout).

Conversations open on a copy read ahead from `GET /api/chats/{id}/opening` when
they have no saved copy: the stream then resumes from its cursor. A saved copy,
even an outdated one, is kept with its loaded pages and reading position. The web reads ahead when the pointer or the focus rests on a Fil row for 150 ms;
moving through the Fil reads nothing ahead. Android has no hover: it reads ahead as a finger lands on a Fil or
conversation-list row, and for the pager's neighbouring conversations that have
no saved copy, instead of opening a stream for them. Reads ahead run one at a
time, a later press abandons an earlier one, and none run offline. Saved copies
from before summarized activity are dropped: the web moves to `cairn-history-v5`,
Android to its snapshot format 4 (then 5 once runs merged into conversations).

## Réglages natifs Material 3 Expressive (2026-12-10)

Sur Android, l’écran **Réglages** adopte une présentation native Material 3 Expressive :
barre supérieure rétractable avec recherche dédiée dans les réglages, carte d’en-tête
**Compte Cairn** et installation active (ouvrant la fiche de connexion et le sélecteur
d’installation), groupes segmentés avec badges d’icônes tonals (**Espace de travail**,
**Intégrations et infrastructure**, **Installation** ou **Activité** selon le rôle, et
**Cet appareil**), et retrait du doublon **Règles** (déjà accessible depuis le dock).
**Connexions IA** résume l’état et les quotas par fournisseur sous forme de cartes
compactes à barres de progression en ne soulignant en corail que les comptes requis ou
bas ; **Plugins** affiche une pastille d’état calme et met en avant les demandes ou
alertes ; **Notifications** propose un interrupteur natif direct tout en conservant son
écran complet ; **Apparence** s’ouvre dans une feuille modale native avec aperçus
**Système**, **Clair** et **Sombre**. L’ancien écran monolithique « Paramètres et accès »
est scindé en **Configuration** (agents de code par défaut, Mode Plan, stockage par
tâche, nettoyage automatique et infos serveur), **Accès et assistants** (autorisation
OAuth, adresse MCP, jetons et journal d’audit) et **Mises à jour et diagnostic**
(versions APK et performances de l’appareil). Toutes les capacités et restrictions de rôle
(propriétaire vs membre) restent alignées avec le web, le MCP public et
`cairn_installation` ; le web conserve sa barre latérale de réglages et ses pages dédiées.

## Runs without triggers or recovery points (2026-12-07)

Every run is a conversation turn, so neither app shows a trigger: the web run
history drops its Trigger column and run details their “Triggered by” fact;
Android drops « Déclenchement ». Recovery points no longer restore runs, so
neither app shows a resumed-from notice in the execution panel, and the offer to
start a fresh agent session after a restoration is gone from both apps, from the
public MCP and from `cairn_installation` (`restart_chat_session`). Worktree
cleanup depends only on the run's managed workspaces in both apps.

## Composer drafts without links (2026-12-07)

The web keeps composer drafts only in account-scoped browser storage and moves
them between the central Beacon and installation subdomains through the opaque
transfer mailbox. It no longer reads draft text from a link (`?draft=`) or
carries it through sign-in. Fil section folding is stored per section. Android
keeps its native draft storage and never accepted draft text in links; public MCP
and `cairn_installation` are unchanged.

## Navigation, Fil et Réglages (2026-11-29)

Le Fil affiche une liste de conversations actives en sections repliables
**Besoin de vous**, **À lire**, **En cours**, **En attente** et **Récent**.
Les sections vides sont masquées. **Récent** est repliée par défaut et Android
mémorise l’état des sections sur l’appareil. L’en-tête du Fil propose une action
globale pour tout marquer comme lu (y compris les éléments non lus de
**Besoin de vous**), et la section **À lire** propose une action dédiée aux
résultats terminés, en réutilisant les marques de lecture du compte. Une
conversation déléguée reste sous la conversation qui
l’a lancée lorsque les deux figurent dans la même section. Le lecteur d’écran
annonce le demandeur sur les lignes imbriquées sur les deux plateformes. La recherche du Fil
trouve aussi les conversations des sections repliées. Le balayage entre
conversations suit l’ordre affiché des sections et du regroupement par demandeur.
Sur Android, il conserve cet ordre lorsque la lecture d’un résultat le déplace
dans le Fil. Sur le web, la ligne du Fil qui a le focus reste visible quand la
fenêtre devient moins haute ou quand on active **Back to Cairn** au clavier.
Au pointeur, ce retour conserve la position de défilement. Le bouton d’ouverture
annonce le statut de la conversation, y compris le compte à reconnecter, et le
texte de l’aperçu quand il est affiché. L’aperçu s’affiche au-dessus ou en dessous
de la ligne sur le web. Sur Android, un appui prolongé ouvre sa fiche.

**Atelier** devient **Réglages**, avec les groupes **Espace de travail**,
**Activité** et **Installation et compte**. Les destinations existantes
restent accessibles selon le rôle dans l’installation.
Sur le web mobile, ouvrir une section de réglages ramène l’affichage en haut et
place le focus sur le bouton de retour quand le lien d’origine disparaît. Le
retour au clavier depuis une section compacte de l’éditeur d’agents ou de MCP
replace le focus sur cette section dans la liste.
Sur le web, le raccourci **E** agit sur la ligne du Fil qui a le focus ou sur
la conversation ouverte quand le focus se trouve dans son contenu. Cliquer dans
la barre latérale hors d’une ligne quitte la conversation pour ce raccourci.
Les mises à jour du Fil gardent la ligne focalisée à l’écran. Sur le web, si le
bouton d’un menu ouvert sort de la zone visible pendant le défilement, le menu se
ferme et le focus revient à un contrôle visible du Fil. Quand un aperçu d’éditeur
d’agent ou de MCP devient compact, son titre prend le focus si le contrôle
focalisé disparaît. Réactiver une destination au clavier dans la barre latérale
place le focus dans la page, sur l’onglet actif pour **Integrations**. La liste
des machines affiche les colonnes d’utilisation et d’agents si la largeur de
la liste le permet. Android présente ces actions et données dans ses écrans
natifs.
Sur le web mobile, **Back to settings** depuis Beacon rend le focus à
**Account** après le retour sur le domaine de l’installation. Le retour depuis
les réglages du compte sur Beacon conserve la conversation et
transfère ses brouillons entre origines. Quand le stockage de session est plein,
l’historique du navigateur conserve la destination de retour après rechargement.
Si les droits d’un membre arrivent au retour de Beacon, son texte et son choix
**Plan first** suivent l’agent autorisé dont le champ est libre. Les réglages
Android restent dans l’application.
Sur le web, fermer la fiche compacte d’une règle rend le focus à sa ligne,
à la première règle visible ou au titre de la liste si elle est vide.
Sur Android, les statuts du Fil et les résumés de **Réglages** utilisent les
couleurs de texte du thème natif, avec un contraste d’au moins 4,5:1 en clair
comme en sombre.
Sur le web, la fiche **Connection** reste ouverte au changement de largeur et
rend le focus au contrôle visible. Annuler une nouvelle conversation lancée
depuis la palette rend le focus au champ en cours d’édition.

Le web passe à une barre latérale unique, n’affiche plus de barre supérieure
permanente (elle reste affichée en secours lorsqu’une mise à jour d’installation
est requise ou en cas d’erreur de protocole) et affiche les réglages dans un mode
de la barre latérale. En mode de récupération, le web limite cette navigation
aux sections de réglages et Android affiche son écran de récupération.
Android conserve son dock sur téléphone et son rail sur
grand écran. Ses destinations principales s’affichent sans barre supérieure et
les réglages s’ouvrent sur leur propre écran. Sur les deux plateformes, une
conversation en cours ou en file qui attend un compte reste dans **Besoin de
vous** même si sa file de messages est en pause. Sur une ligne signalant un compte
à reconnecter dans **Besoin de vous**, Android ouvre **Connexions** pour le
propriétaire et la conversation pour un membre, tandis que le web ouvre la
conversation dans les deux cas.

## Programmations et Fil (ADR-0094)

Web et Android ouvrent **Programmer un agent** depuis les Règles. Le formulaire
choisit l’agent, le projet, le brief et un cron à cinq champs ou une date unique
avec fuseau IANA. Android utilise les sélecteurs natifs de date et d’heure.
Les deux éditeurs prévisualisent les prochaines dates d’un cron dans son fuseau.
La liste et le détail affichent la prochaine échéance enregistrée par le serveur.
Le formulaire crée une règle Horloge avec une condition de chevauchement que
l’éditeur complet peut modifier. **Lancer maintenant** apparaît lorsque le
serveur l’autorise et ouvre l’historique de la règle.
Sur les deux plateformes, cet historique ouvre les conversations lancées par la
règle et celles issues des anciens runs de la mission.

Le Fil montre l’origine des conversations programmées, les résultats bloqués
et les questions. **Reporter jusqu’à**, **Rétablir** et **Marquer comme lu**
s’appliquent au compte connecté. À l’échéance, le rappel remonte dans le Fil,
y compris pour une conversation en pause ou déléguée. **Marquer comme lu** sur
une ligne reportée utilise l’échéance affichée. La lecture automatique en
ouvrant la conversation conserve un rappel à venir. Les écrans de missions
ont été retirés. Le journal permet de consulter une exécution et d’ouvrir sa
conversation.

Sur le web et Android, une conversation qui attend une reprise automatique,
par exemple la fin d’un job en arrière-plan, reste dans **En attente** sans
compter dans **À lire** au seul motif que le tour qui a programmé l’attente a
réussi. Les questions, échecs, résultats bloqués et rappels restent visibles
selon leurs règles habituelles. Le serveur applique le même calcul aux listes
exposées par les deux interfaces MCP.

Les deux interfaces utilisent les mêmes opérations que le MCP public et
`cairn_installation` pour créer et déclencher une règle Horloge. Le MCP public
reporte et marque lue une conversation pour le compte qui a autorisé son accès.
Ces actions personnelles requièrent une délégation de compte dans
`cairn_installation`.

## Stop during native cleanup (ADR-0087)

During a completed turn's deferred cleanup, web and Android keep Stop available
in the chat composer and run view through the existing authorized actions.
Android also presents its native confirmation from the conversation menu.
Both apps use the retiring attempt's state while a different destination
backend is selected.
Stop pauses the conversation and retains messages written after the turn ended.
Public MCP and `cairn_installation` use the same stop and cancellation actions.

## MCP list, connection page and paste-anything add (2026-11-28)

Web (`Mcps.vue`, `McpPage.vue`, `McpAddDialog.vue`) and Android (`McpsScreen.kt`,
`McpPage.kt`, `McpAddSheet.kt`) share the MCP redesign. The list puts connections that need
someone first (« À traiter ») with the reason and the action that fixes it (sign in, replace the
token, choose a sign-in, retry or test), then the ready ones with their enabled tools, the agents that reach them,
their health and last check, then those turned off; a search and All / Needs you / Connected /
Off filters narrow it. Each connection opens on its own page: header with health, last check,
Test, availability switch and a menu (sign in again, disabled while edits are unsaved so the
saved client and scopes are not used by mistake, remove credentials, delete), an overview
(status banner and its action, enabled tools and agents tiles, endpoint with copy, sign-in and
agents summaries) and the Server, Sign-in, Tools, Agents and Network sections. Tools carry an
explicit policy (every tool including new ones, or only those picked: at most 500, starting from
every tool only when the catalogue has 500 or fewer, with a note and a refused save beyond), a search, enabled/off and
effect filters, effect badges from MCP annotations and family groups with group toggles. Agents
lists who reaches the connection and how many tools (only tools the server still lists count), with a link to each agent's MCP section;
the main agent is shown as always having access. Edits stay in one draft saved with the
connection's revision from an unsaved-changes bar, with the same validation. The draft keeps the
version it started from: a refresh replaces it only while nothing is edited, and saving sends that
version's revision, so a change made elsewhere meanwhile is refused (409) instead of reverted; a
late refresh carrying an older revision is ignored. Editing pauses during a save. Saves in the
same mode preserve older inactive fields that still identify the stored credentials. Tool selections compare as sets, so turning a
tool off and on again leaves nothing to save. Leaving the page with unsaved edits, back or through
a link to an agent, asks before discarding them. A saved variable removed and typed again is replaced, not deleted. Changing the endpoint's
identity (connection type, address, sign-in, OAuth client or scopes, the latter compared as the
server stores them) says, in the Server and Sign-in sections,
which saved credentials it removes and clears any token or client secret typed for the old
endpoint. Removing credentials advances the draft by one revision when it was current. Untouched
saved variables are dropped and entered replacements stay in the draft. A remote connection that
was connected, or that received a new token, is tested again after saving when its sign-in is
ready. Each automatic test is bound to the configuration just saved or added. Test and
sign-in are disabled while the editor has unsaved settings. With current managers, direct
actions also use the displayed revision. Testing a command requires an explicit test or add action.
An explicit empty environment value can be saved. Android asks again for newly
typed values removed from a restored draft. Android keeps edits whose endpoint
or arguments look like credentials in memory across rotation and clears them
when the process ends.

Health follows the same rules on both platforms: OAuth connections without stored tokens
(`signedIn`) or asked to sign in again need a sign-in; a bearer connection
without a token or any other `needs-auth` connection shows
« Identifiants requis » and is fixed in the Connexion section (« Remplacer le jeton » for a
token, « Choisir la connexion » without sign-in), never by an OAuth sign-in; a plain connection
error is retried. An upstream refusal on a bearer connection also offers token settings. Unconnected OAuth
connections without a manual client ID also offer a direct shortcut to OAuth settings on both
platforms so a person can enter a provider-issued client ID if CIMD or automatic registration is
refused, and the Client ID field explains this fallback. The OAuth callback URL is
the connection's, or the installation's (`{beacon}/installations/{id}/mcps/callback`) before any
connection exists. Adding starts from
one field that accepts a URL, a command line or an `mcpServers` / `servers` / `mcp.servers`
configuration, read as strictly as `JSON.parse` (bare words are refused): URLs are probed with `POST /mcps/probe` to prefill the name and pre-select the
detected sign-in, the private-network switch appears for private server or OAuth metadata addresses and blocks
adding until allowed, and adding waits for the probe since the detected sign-in decides what is
saved, for at most 8 seconds: a slow server can then be added with the sign-in chosen, and a
late answer can update the draft until that server's creation is submitted. A URL edited or replaced before its probe is not
probed. URLs with a query or token-shaped path are tested after adding. A probe error is shown even when the server answered, and the private-network switch stays
visible while a new probe runs. A URL or command already used by a connection the list shows gets
a warning that adding it creates a
second connection. Commands get their environment rows. For a recognized direct launch, changing
only the server arguments keeps typed replacements for matching pasted variables. Editing the
program, its lookup settings or an opaque launcher option uses the values or placeholders in the
new paste. A temporary syntax error keeps the previous command available
for comparison until the command is valid again. Hand-added rows and values stay in the form.
A pasted literal with the same name leaves both rows visible so the user can resolve the duplicate.
A required pasted variable needs a value until its assignment is removed from the command.
A URL never carries variables. Configurations become a checklist that disables servers
already added (as the list shows them), carrying headers other than `Authorization: Bearer`
(« En-têtes non pris en charge ») or configured for the legacy SSE transport (« SSE non pris en
charge », not probed). Fill in environment values and bearer tokens in the form
and replace placeholders in pasted URLs and command arguments before adding. If a pasted shell
command assigns a variable more than once, its final assignment fills one row. The editable
environment rows must have unique names, and each server needs a name. Private access is explicit: servers
are probed without it, even when they carry a token (probes never send credentials), and those on
a private address or reported private need their own
« Autoriser le réseau privé » switch before adding. A replacement URL needs its own consent,
including when editing a saved connection. A server's last answer keeps that switch in
place while it is probed again. Adding waits until every selected server's
probe has answered, for at most 8 seconds after the latest probe started (a probe started by
allowing private access blocks again), after which slow servers are added
without a detected sign-in (only a server's latest probe counts), and a server whose probe asks for a
token needs one before it is added, then is saved with it. One button adds and
signs in, adds and tests (then opens the page), or adds every chosen server. The
form says that command tests run in the installation manager’s home directory. Tests and OAuth starts use the saved revision. A retry retains its
creation ID and the probe result that informed its settings. Leaving and returning to a
single endpoint after a lost response asks the person to check the list before resubmitting.
The same applies when that endpoint moves between paste formats or gets a new import name.
On Android, if the process
dies with no reply to a create on a credential-bearing endpoint, the sheet asks the person
to check the list before submitting again. A failed sign-in start opens
the created connection's page with the error, and an import acknowledges each successful
stanza separately. The official Slack endpoint requires a registered client ID and the
app's approved user scopes on both clients. Setup errors offer the OAuth settings. The paste parser
(`McpInput.kt`) and connection rules (`McpModel.kt`) mirror `mcp-input.ts` and `mcp-tools.ts`
and are tested case for case, including the suggested names.

Platform differences: Android labels are French (« À traiter », « Prêts », « Désactivés »,
« Lecture seule » / « Écrit » / « Destructif »; the whole-catalogue and leftover tool groups are
« Outils » and « Autres »), while suggested connection names stay identical to the web's. Adding
uses a modal bottom sheet instead of a dialog, and the page uses pushed section screens with a
system back that first returns to the overview, like the agent page. On wide screens, unsaved
edits hide the navigation rail so leaving uses the discard confirmation. OAuth sign-in opens a
Custom Tab and the list or connection page polls the native sign-in until it ends instead of
redirecting the whole page. Android ends the pending sign-in and checks the latest connection list
before showing the result. If the list read fails, Android reports the error and keeps the sign-in
result for the next read. A missing-connection warning can appear right away when the connection
is absent from the cached list. A warning about another MCP stays on the detail page that received
it. After « Ajouter et se connecter » Android opens the new connection's page already waiting for
that sign-in. Both editors use one field per command argument and preserve embedded line breaks.
Both refresh agent grants when opening the MCP list or a
connection, and when opening the Agents section. « Modifier l’accès » opens the agent page directly on its « MCP & outils » section through
an optional `section` route argument. Android keeps the page's draft and the add sheet's choices (name, chosen sign-in, client
ID, scopes, private-network grants, a pasted configuration's selection and names) in saved
state, so they survive process death. Oversized pastes, drafts and serialized choices stay in
memory across rotation. Saved state never holds the tool catalogue or typed
secrets (token, client secret, variable values). Typed secrets are kept in memory only: they
survive a configuration change such as a rotation, not process death, after which they must be
typed again, and a new variable left without its value blocks saving (« À renseigner ») rather
than being saved empty. A restored import still requests a previously typed bearer token
when the server cannot be detected again. The add sheet's pasted text follows the same rule: it is kept in memory
across a configuration change, and in saved state only when a heuristic finds no credential in
it: no `Authorization` token or other header, no non-placeholder environment value or leading
`NAME=value`, no literal environment assignments in command arguments, no value after or attached to a flag whose name mentions a token, key, secret,
password, auth, API or credential or to `--header`/`-H`, no argument holding `Authorization:` or
starting with `Bearer `, no argument or URL path segment shaped like a generated key (20 or more
characters with mixed letters and digits, including JWT and Base64 punctuation), and no URL query, fragment or user info, whether
pasted or given as an argument. The app saves only parsed JSON without unsupported fields,
so raw values dropped by parsing stay in memory. Unreadable text is not kept. A secret of another shape, such as
a short positional argument, is not recognised and may be kept. Identities derived from
recognized credentials use a key held only for the life of the process. After a response is
lost, a reopened add form refreshes the connection list and offers to retry the original
request with the same creation ID, held only in memory. A receipt for an edited or deleted
connection ends the retry and refreshes the list. If the account or installation changes
during an import, outstanding entries stay with the original installation.
If memory is lost, only a marker survives
and the form asks the owner to inspect the list before continuing. The web keeps no draft
across a reload. Imported command arguments must be an array of strings on both clients.
Both clients distinguish a private MCP address from a private OAuth provider, so choosing
a bearer token for a public MCP does not require access to unused OAuth endpoints.
An imported server whose catalogue responds without credentials offers a per-row choice
to add it without OAuth sign-in when the probe also identifies OAuth. A private MCP address
still requires the user to allow private network access for that row.
Both clients inspect at most four pasted servers at a time and identify rows whose
sign-in check was unavailable.
Each row uses the current probe result when its create starts. Retries reuse their
original submitted settings. On Android the raw MCP search text stays in memory.
Without CIMD, a private automatic OAuth registration endpoint prompts for private access
or a registered client ID before an OAuth connection is added. Both the single-URL
form and individual imported server rows support that choice.
Android marks copies of a server URL or command as sensitive to hide the system clipboard preview.
The HTTP API, public MCP and `cairn_installation` provide the probe, tool annotations,
optional creation retry and revision checks, and the committed revision after removing
credentials. All three keep the existing management authorization.

## Conversation waiting states without engine vocabulary (2026-11-28)

Web and Android stop naming the engine while a turn starts. A message on its way says
nothing under its bubble (no "Sending…", "Starting agent…", "Sending to agent…" /
"Envoi en cours…", "Démarrage de l’agent…", "Transmission à l’agent…"); only a wait the
person can resolve, a missing coding-agent account, is still named. From the moment a
message leaves, the working indicator shows the agent thinking ("Main agent is thinking" /
"Main agent réfléchit"), timed from the send. A turn still waiting for a free slot says so
under the indicator only after 4 s ("Waiting for a free slot" / "En attente d’une place
libre"), and the conversation header no longer shows "Queued" / "En attente" for it.
Between steps the indicator says the agent is working, without repeating the last step.
Its title sits centred on the halo; a detail line (the running command, or the lasting wait)
opens under it without changing the row's height. While a reply streams the indicator
steps aside and returns
only after one quiet second. The indicator's row opens and closes its height (260 ms). A row
joining the end of an open conversation rises 10 px from 98.5 % of its size as it fades in
(420 ms, ease-out `cubic-bezier(0.16, 1, 0.3, 1)`; the web also brings it into focus from a
3 px blur). Rows shown as the conversation opens (its first 700 ms; on Android also after a
swipe to it or a return to the foreground), older pages, rows ahead of another row, rows
reached later by scrolling and replaced rows neither move nor fade. A sent message keeps its
row from send to delivery, its arrival continuing as it is delivered. The exclusivity
suspension notice arrives the same way when it joins the end of the conversation, and a row
joining just ahead of it still counts as the end.
A short conversation now starts at the top on both clients (a run's activity still sits at
the bottom): a new conversation's first message rises from the composer to the top (520 ms)
and the reply is written under it. Android opens a conversation it just created on the sent
message instead of the loading outline and its "Connexion…" status. Step summaries say
"Browsed files" / "A parcouru les fichiers" for file listings and drop the "1 step" /
"1 étape" count. Reduced motion (web) keeps rows still; on Android the system animator
duration scale stretches or shortens their motion, and turning animations off keeps them
still. Public MCP and `cairn_installation` are unchanged: these are presentation-only changes.

In an idle conversation the composer rests on one line. Focusing the message or using
the chevron reveals the model and Plan controls. Returning to the transcript folds the
field without discarding text. New conversations, pending work, recovery and attachments
retain their visible controls. The web blurs the feed behind the field with backdrop-filter.
On Android the area around the opaque field is transparent. The history scrolls
behind it without blur or fading, including while the agent works. The field stays
above system gestures and the keyboard, and the last message settles above the controls.
Both clients use the blue message surface, the agent’s initial, and show known step
times. The web keeps copy and fork beside the
reply heading and Android retains the native action row. The disclosure changes only
presentation. Sending, steering, waiting, planning and selecting a model use the existing
UI and tool contracts. Both clients track `conversation_composer_expanded` without
message or agent data.

Sending a message in an open conversation flies the new bubble from the composer's top to its
place (rising and scaling 0.96→1, 420 ms, settle easing) instead of the generic arrival; a new
conversation's first message keeps its rise. While a reply streams, a steady caret follows its
last words (the last paragraph, list item or heading, never code or tables); it is not part of
the text, so it is never selected or copied, and it fades over 160 ms once the reply is
complete. A row added to a streamed table fades in as it rises 4 px/dp (160 ms). The web draws
the caret with a CSS `::after`. Android draws it on the text view's canvas only for agent
replies. Generic Markdown on Android can stream without adding a caret.

Agent steps and activity cards animate only what changes live. Opening or closing the steps
timeline or a card's details animates its height and fade (260 ms) with a rotating chevron. In
an open timeline, the page stays pinned until the reader requests newer steps. When the
new steps extend that page without replacing any rows, they rise and draw their connectors
(420 ms). A visible step that fails shakes its mark twice (260 ms), and one that finishes
pops its mark from 0.6 to 1 on the spring curve. Neither app replays a completion that
happened on a different page.
The folded summary crossfades in place. Diff counts carry a
small green/coral bar of the added share that animates only when the counts change while shown.
On the web the bar sits beside the card's header counts and grows in when counts first appear;
on Android it sits beside DiffView's counts in the details and appears at its final width.

Plans, subagents and waiting groups announce changes they show live. A step that finishes
fills its segment from the left, pops its circle with a spring and then draws its check; a plan
that completes crossfades its header list into a popping check. The plan bar's ring and a
waiting group's k/n ring sweep to their new share (420 ms, settle easing); a subagent that
reports back fades its colour and pops its pill or dot once (0.9→1).

Both clients suppress animations of restored state during the first 700 ms and while catching up with
history. A closing recovery notice immediately stops accepting cancellation. A web notice
interrupted while opening closes from its current height. The question banner and recovery notice open and
close their height with a fade and small rise, the question count crossfades and recovery
attempts recolour; an outcome appearing live settles its warning once with a spring, its
evidence opens and closes and its chevron turns; deliverables joining a rail arrive in a 60 ms
cascade (fade, 8 px/dp rise, 0.97→1), while a new version keeps its card; a rail that first
appears arrives with its row. On Android the read-only question notice's count changes in place.

In all of these, states already finished when shown rest without replay. Reduced motion (web)
turns the motion off; Android follows the system animator duration scale through Compose and
snaps every change when it is 0. Public MCP and `cairn_installation` are unchanged.

## Signal Pur login and MCP OAuth consent (2026-11-26)

For clients using CIMD, both consent screens show the client document's domain
alongside the redirect destination. Android labels it « Domaine du client » and
web labels it “Client domain”. External MCP connections select CIMD automatically
on both platforms through the shared installation OAuth service. The public MCP
and `cairn_installation` already use the same connection settings operations;
OAuth consent stays with the signed-in person.

Web and Android share the Signal Pur presentation for account sign-in and MCP OAuth
authorization: a calm beacon backdrop, unified provider order (passkey first, then
Google and GitHub with brand marks, then email code), an 8-digit segmented code
input with inline resend cooldown, and styled Beacon HTML pages for native GitHub
handover confirmation and completion.

MCP OAuth consent (`Authorize.vue` on web and `AuthorizeScreen.kt` on Android)
reaches parity: both display the client-to-Cairn bridge, the amber unverified-client
trust card with redirect destination (`HTTPS` vs local app), an installation selector
across owned installations (web defaults to the account's last-used installation and
opens consent on Beacon's `/authorize` page even from a workspace link; Android defaults
to its current installation), tiered scope cards highlighting elevated `run` access,
and inline identity confirmation status driven by `/mcp/oauth/preview`'s
`confirmationRequired` field. Android auto-previews shared authorization links and
renders a dedicated post-decision summary card; web also wraps `McpCallback` and
`PluginOAuthCallback` in a shared Signal transition card while Android surfaces
outbound MCP OAuth progress in a dedicated status card. Account sign-in and MCP
authorization remain Beacon-managed UI actions. As on web, Android now opens a shared
authorization link for any signed-in account; accounts that own no installation see why
Allow is unavailable, and Beacon still enforces ownership. Public MCP and `cairn_installation`
operations and authorization are unchanged.

## Shared diagram engine spec and mirrored modules (2026-11-26)

Web and Android continue to parse and lay out Mermaid flowcharts, state
diagrams, sequence diagrams and pie charts natively with no WebView or
third-party diagram library. Both engines now read their shared limits and
layout constants from `packages/contracts/diagram-spec.json` (generated into
`packages/contracts/generated/diagram-spec.ts` and
`apps/android/app/src/main/java/build/cairn/contracts/DiagramSpec.kt`), and
follow the same mirrored module structure (`apps/web/src/diagram/*.ts` and
`apps/android/app/src/main/java/build/cairn/app/ui/Diagram*.kt`) pinned by
`tests/fixtures/diagrams.json`. No rendering, contract, MCP or
`cairn_installation` behavior changes.

## Side questions in the conversation panel

Both apps put the general question action in the conversation panel, including
in fullscreen. It appears when the agent can answer or the conversation has saved
questions. The row shows pending work, unread answers, failures or the saved
count. A polite live region announces changes even when the panel is closed.
The conversation header and the live working row no longer carry a separate
side-question button.

Side questions fill the screen on Android, on the web up to 640 px wide
and on touch devices up to 1024 px wide. The header and composer stay clear
of system bars and the keyboard while the thread scrolls. Desktop keeps the
floating panel. Back returns to the overview. The thread separates the user's question from the Markdown answer,
keeps the composer available while reading and offers provider details under
the information button. Per-reply counts and text selection still open the
corresponding context. A linked question embeds a tappable excerpt with an arrow
inside its bubble. It shows the selected passage or the beginning of the referenced
reply, falling back to a source label when the reply is outside loaded history.
General questions have no link. Public MCP and `cairn_installation` operations and access
checks are unchanged.

## Installation navigation before draft handoff (2026-11-15)

Web suspends background direct negotiation as soon as installation navigation
begins, including canonical UUID-to-slug redirects after MCP OAuth. Draft
handoff still completes before leaving; a failed handoff restores the current
page's transport. Android uses its existing native installation navigation and
does not load intermediate web documents or transfer drafts across browser
origins. Both apps retain direct connections with relay fallback; public MCP
and `cairn_installation` operations and authorization are unchanged.

## Model picker during catalog loading (2026-11-14)

Web keeps its model-picker button as the pointer target while catalog results
replace a raw model ID with its display name. A click during that update opens
the picker, including the Auto connection choice. Android retains its native
clickable model-picker control, which has no DOM text-target replacement.
Model, reasoning and connection selection remain the same on both platforms;
public MCP and `cairn_installation` operations and authorization are unchanged.

## JavaScript hook rules (ADR-0075)

Web and Android expose the same rules list, search, creator/stopped filters,
agent and plugin entry points, rule detail, creator controls, owner emergency
pause, budget reset, duplication, deletion, immutable versions and triggering
history. Both obey the server's allowed actions and history visibility; a
notification for an exhausted rule opens that rule in the selected installation.
The public MCP and `cairn_installation` already expose these operations through
the rule CRUD/catalog/history contracts, preserving their distinct authority.

The agenda orders each active Clock by its server-provided next run, shown
in the device time zone. The week starts on Monday. Pick a day, page by week
or return to all dates. Clocks without a date, event rules and stopped rules
stay visible in their own groups. The agenda never projects future occurrences.
Event and undated rows offer the creator switch when allowed. Only a sole
disabled block offers reactivation. Other blocks open the detail for resolution.
Android offers search and a Create menu in its toolbar. Web retains direct
schedule and new-rule shortcuts, shows two columns for a wide agenda and
keeps automatic detail selection for event-only lists. Both retain technical
schedule details in the rule. Public MCP and `cairn_installation` use the shared
`list_hook_rules` fields (trigger, nextRun, blocks, allowed) and the existing
`set_hook_rule_enabled` operation under their respective grants.
`RulesCreationCases`, `rules.spec.ts` and `hook_rules.rs` exercise these paths.

Both editors default to an event handler with separate name, execution agent,
trigger JSON and advanced settings (limits, description and allowed targets).
Android accepts the execution agent ID from the reference, web offers a selector.
Type `cairn.` for method completions in either editor. The body can use payload, event, values, now and awaited cairn calls,
including `ruleConversationWorking()`, `valueEquals(name, expected)` and the
`unlessRuleWorking` option of `startAgent`. Both
editors retain the legacy builder option and show source and saved settings or steps
for each saved version. Both highlight JavaScript in the editor and saved versions
and color the compiled JSON. Web uses Highlight.js and a native textarea. Android
uses color spans in Compose, treating template literals as a single string.
Both fall back to plain text above 64,000 UTF-16 code units. Android also limits
styling to 4,096 spans. The web editor uses native text when any line has
more than 48 highlighting tag boundaries to keep the caret aligned at
fractional zoom. Web also uses plain text for literal nulls and for saved
source containing carriage returns to preserve the
original characters. The stored source, selection and copy operations are unchanged.
Readers can load older versions in pages. Android
compacts large previews and pages long read-only text. Above 320,000 UTF-16
code units the copy button copies only the displayed page.
A rule opened from a plugin or agent uses that context in the starter code.
If the requested agent or hook is unavailable, the starter asks for a replacement.
Both show the helper reference, catalog, validation results, compiled definition
and a preview of recurring Clock dates. Code is checked on the installation
after typing pauses. Only a successful check of the current draft enables save.
The isolated worker can build conditions and actions but cannot invoke a tool.
The service rechecks the exact definition and permissions before writing.
Legacy versions open as JavaScript returning the stored definition. Both apps
compact large definitions and block conversion of unsafe integers to prevent
rounding. The installation refuses to convert a legacy double such as 1.0 to an
integer because that changes its CEL type. For those rules and definitions that exceed the storage limits even
after compaction, both editors direct the user to the structured API.
The schedule shortcut and plugin template installer still create ordinary rules.

A state-only revision change is refreshed while preserving the draft. A newer
saved definition can be reviewed, adopted or explicitly replaced by the draft
as the next version. Both rule editors reuse the same creation UUID with the
latest checked draft, including after native recreation. If the first request
committed, they show that saved version and its compiled steps before offering
to save later edits as a new version. Otherwise they create only the latest
draft. Both clients recognize a committed replacement after
a lost response by comparing source and compiled steps with the saved version.

If edit rights disappear, both retain the draft for copying. Android uses a
short saved-state reference to an encrypted private snapshot scoped to the
account and installation. Saving or explicitly discarding removes that snapshot.
Web confirms navigation or page exit with unsaved edits. Both platforms show
step results, retry counts and resume times in history.

## Search during workspace startup (2026-11-13)

Web registers its existing workspace shortcuts before the initial resource lists
finish loading, so Ctrl+K and Cmd+K open search as soon as the composer is usable.
Closing search keeps the draft and returns focus to the composer. Android keeps
its existing native header search action; it has no web keyboard-listener startup
dependency. Search operations and authorization on public MCP and
`cairn_installation` are unchanged.

## Composer focus for a new conversation

Choosing **New conversation** puts focus in the message field. On the web this
includes the default command in the Ctrl+K or Cmd+K palette, even when it opens
from an existing message field or an empty conversation. Android requests native
input focus when the new-conversation screen is active and its composer can be
edited. On wide screens, selecting the rail action again focuses the open draft.
Input focus is local to each app. The public MCP and `cairn_installation` expose
the underlying conversation creation and messaging operations.

## One search button in the Android Fil (2026-11-08)

Android drops the Fil's own filter button (« Filtrer le fil ») and its field,
which duplicated the installation header's search button right above it. That
search finds conversations by title, agent or project, and missions by name,
tags or prompt; a mission result opens the Missions tab, not one of its runs.
The filter matched each Fil row's title, status line, agent and project within
the selected view, so Android no longer narrows a view, finds a row by its
status line (a failure, a waiting question, a required account), finds a mission
run by its agent, or finds a run whose mission is gone. The title row keeps its
height when its read-all action comes and goes. Platform difference: web keeps
the Fil filter beside the title (`/`). Presentation only: no contract, MCP,
`cairn_installation` or stored schema changes.

## Explicit VM/native moves (2026-11-07)

Web and Android label destinations with their backend. Explicit cross-backend
changes now expire the working environment after file-loss confirmation, as
described in the confirmed node changes entry below. History, attachments and
artifacts stay in the same conversation; no disk or engine session follows.
Public MCP and the installation tool share that behavior with either chatId or
runId for backend migration, plus ordinary move_to_node.

## Direct conversation read action in the Fil (2026-11-07)

Conversation rows no longer have an overflow menu on web or Android. Unread
conversations that can be acknowledged show a check button instead: “Mark … as
read” / « Marquer comme lu : … ». One click marks the result read without opening
the conversation; read conversations and work without a read action have no row
button. Web reveals the check on hover or keyboard focus and keeps it visible on
phones; Android uses its native round check action. Mission menus retain their
existing actions. This changes presentation only: both apps still use the same
account-scoped read operation already exposed by public MCP and
`cairn_installation`; no authorization or contract changes.

## Folded missions and result previews in the Fil (2026-11-06)

Two or more missions in a row that finished as expected and were read fold into
one row: two stacked avatars, “3 missions finished” / « 3 missions terminées »,
their names and the latest time. Tapping it unfolds them on a thread line. A
lone one, a mission with delegated work below it, unread or unfinished work stay
rows, and filtering (web only since 2026-11-08) shows every match
unfolded. Web also unfolds the fold that
holds the work open beside the Fil.

Unread finished work with a result preview can be read without opening it. Web
shows a card beside the row after a short hover (or keyboard focus), on pointers
that hover. The card stays visible while its row has focus or either the row or
card is hovered; Escape dismisses it, including a pending opening. Android opens
a sheet on a long press (with haptic feedback and an
« Aperçu » action label) with an « Ouvrir » button. The sheet opens fully and scrolls so this
action stays reachable on short screens and with enlarged text. Neither marks the work read.
Android now carries a mission run's `preview`, as web did. Presentation only: no
contract, MCP, `cairn_installation` or stored schema changes.

## Quieter Fil rows (2026-11-06)

Web and Android lead each Fil row with one status mark instead of repeating a
status word: a check for finished conversations, a repeat arrow for finished
missions, and coloured marks for questions (violet), failures (coral), blocked
missions (amber), live work and waits. The status word stays only when the row
needs attention or is not finished; finished rows keep it for screen readers.
Titles take one line; the detail line holds the coding agent's mark and the
context. Rows have no separators. A delegated conversation, or a mission waiting
on its requester, sits right below the work that started it when both are in
the view, on a thread line and without « ↳ Délégué par … » / “Delegated by …”;
otherwise it stays in place and names its requester. Both clients traverse the tree iteratively and show the level and direct requester from the second nested level onward. Web opens the row menu
over the time on hover, and spins the live mark unless reduced motion is set;
Android keeps its row action button and a static live mark. Presentation only:
no contract, MCP, `cairn_installation` or stored schema changes.

Each row now leads with its agent's avatar (portrait or initial), the status
mark in its corner while the row asks for something; finished rows show the
avatar alone. The detail line gives the project, or the agent without one, with
a repeat arrow for missions. The header names the agents at work as a stack of
up to three avatars (“2 at work” / « 2 au travail »), which opens En cours. The
filter hides behind a search button and unfolds below the title (`/` on web),
staying open while it holds a query; since 2026-11-08 the Fil filter is web
only. À lire / En cours / Tout become a segmented
control whose selection slides between views, with the counts beside each
label. Web orbits a working agent's avatar; Android marks it in the corner.

## Task storage limit (2026-11-04)

Installation owners configure the maximum native disk allowance per conversation
or mission run in Settings → Installation on both platforms. The default is 150
GiB, configurable from 32 to 1,024 GiB. Both use the same revision-guarded HTTP
commands as public MCP and `cairn_installation`; task agents cannot increase it.
The native controller receives the current policy through its authenticated
heartbeat, stops growth requests at the limit and publishes the same cleanup
notice to the agent, web, Android and the run APIs. Workspaces and managed temporary
files count together. Existing larger allowances are preserved without additional
growth or file deletion. Android uses native numeric fields and French labels;
web uses its standard settings form. This does not configure S3 credentials or
change the node's shared storage budget.

## Compact reception and acknowledgement (2026-11-04)

Web and Android show À lire, En cours and Tout as understated native tabs. Rows
keep the title, status, time and context, without truncated result previews or
large action buttons. Read and mission actions live in a row menu; Android also
retains swipe-to-delete for conversations. Answer prompts use violet, errors coral.
Opening synced content while foregrounded acknowledges questions and failed or
finished work, including from a mission's other tabs. Reading changes only the
account's notification state: questions stay unanswered, active work remains in
En cours, and read mission results stay in Tout. Completed delegated conversations
stay consultable with their requester but create no unread notification.
Conversation `readAt` identifies the latest pending question or finished turn;
mission reads retain their observed `finishedAt`, so new work can notify again.
The shared HTTP/public MCP/installation operations expose that timestamp and the
same acknowledgement behavior. Account binding and manage-scope checks are
unchanged; unowned executions are refused. No stored schema or migration changes.

## Native coding-agent configuration

Web and Android expose installation defaults and agent customizations for Codex,
Claude Code, OpenCode and Antigravity. A form and the native text editor share one document,
retain advanced options and comments, show inherited values and offer individual
resets. Both use revision-guarded read, preview and save operations, also available
through public MCP and `cairn_installation` under the same scopes and live authority.
The owner edits configuration; native documents cannot replace Cairn grants,
credentials or transport. Unsupported native plugins and OpenCode automatic
compaction are refused before saving. Settings are frozen per message, including
existing conversations, and retained across retries; native process restarts keep
the saved session and workspace. Android uses native fields and French form labels;
web offers keyboard save and a resizable native text editor. The web save actions
occupy a row below the editor scroll area and scroll with the form in very short windows.

Performance diagnostics: web now matches Android's default-on, account-bound,
foreground-only upload, opt-out, local refresh/reset/copy and native sharing where
available, including without a selected installation. Personal account diagnostics
are UI-only, outside installation MCP/agent grants. Both retain the same Beacon
account authorization, 64 KiB request cap, six uploads/minute/account, 256 windows
and 14-day retention. Android retains schema 1, device/heap metadata and native
frame metrics; web uses closed schema 2, frontend source-build identity, browser
family, API outcome/pending counts, JSON/Markdown timings and event-loop/Long Task
observations where supported. Both report the run log and run details as the run
screen. These browser measurements do not represent GPU frames. Web opt-out is shared across Beacon subdomains; Android remains a phone
preference. See ADR-0043. Coverage: model/monitor/uploader/build identity unit tests,
Beacon telemetry integration tests, browser account/settings diagnostics journeys;
existing Android diagnostics tests cover its unchanged native implementation.

## Web deployment recovery (2026-11-02)

An open web tab checks its frontend build on focus, visibility changes and once a
minute while visible. A new build or a failed lazy page load offers an explicit
reload, preserving the requested route, query and fragment. It never refreshes
automatically over unsaved edits. A failed initial page still shows the recovery
notice. This repairs browser asset loading; Android bundles its screens in the
APK and retains its native update flow described in [updates](UPDATES.md).
Public MCP and `cairn_installation` do not load browser assets, so their existing
capabilities and permissions are unchanged. Coverage: web update unit tests and
Chromium/WebKit journeys against production chunks, including a deployment
between two distinct builds.

## Mermaid diagrams in Markdown (2026-10-29)

Both layouts reserve the asymmetric flag notch when sizing multiline node labels.
Group borders share separation constraints across ranks, keeping sibling groups and unrelated nodes outside each other's frames.
Group titles use the reserved space at the physical top in every direction.
Sequence parent frames include the complete drawn bounds of nested frames, including short labels and empty children spanning unused participants.
Nested sequence backgrounds paint parent before child, behind lifelines. The web viewer refreshes its layout when app fonts finish loading; Android measures its bundled typefaces synchronously. Automatic Fit follows that refresh, while manual zoom and pan stay in place.

Both apps draw closed ```` ```mermaid ```` (or `mmd`) fences in chat Markdown as native
diagrams: flowcharts (directions, node shapes, subgraphs, link styles, heads and labels,
`classDef`/`class`/`style`/`linkStyle`, http(s) `click` links, front-matter titles), state
diagrams (start/end, composite states, choice, fork/join, notes), sequence diagrams
(actors, every arrow kind, activations, notes, `loop`/`alt`/`opt`/`par`/`critical`/`break`/`rect`,
`autonumber`, including start/increment values to hundredths, and semicolon-separated steps
including after the header) and pie charts. Encoded semicolons stay in sequence labels. Large pie totals
move to a full-value legend row, with a sum symbol in the center so digits do not cross the ring. Zero-value categories stay in the legend without an arc. Neither app loads Mermaid or a WebView: `diagram.ts` /
`Diagram.kt` parse the same model and `diagram-layout.ts` / `DiagramLayout.kt` compute the
same scene, drawn as SVG on web and on a Compose canvas on Android with one light/dark
palette. A fence stays code until its closing fence arrives, so streaming never flickers;
unsupported types (gantt, class…) keep the code block, and invalid sources show their code
with a short note. State notes stay physically left/right of their target in every direction;
multiple notes stack with reserved space. Notes on composite states or self-transition states
keep readable source. Links between a group and its own descendants, self-transitions on composite states or subgraphs, and concurrent state
regions (`--`), and sequence participant creation/destruction or `box` groups also keep source with an explanation. Subgraphs with a differing local direction keep source unless
an external member link invokes Mermaid's documented parent-direction inheritance
([syntax](https://mermaid.js.org/syntax/flowchart.html#direction-in-subgraphs)). Each drawing has a source toggle, copy and a full-screen viewer with
zoom and pan, including two-finger translation while pinching. Node links remain usable in the card and the full-screen viewer; Cairn file links use the same installation routing and in-app file viewer in both presentations; dragging a
linked node pans without opening it. This is presentation of existing message text, so public MCP and
`cairn_installation` are unchanged: agents already read and write the Mermaid source.

Platform differences: Android shrinks oversized card previews further when their physical dimensions cannot fit Compose constraints; the full scene stays available in the viewer. Web labels in English, Android in French (« Logigramme »,
« Diagramme d’états »…). The web viewer downloads SVG with embedded app fonts and measured line advances, or PNG drawn with the loaded app fonts; Android shares a PNG with a unique URI per export, so an earlier recipient cannot read a later export through its existing grant. Both PNG paths bound the image
to 16 megapixels and 8192 pixels per side. A failed
diagram's source can be hidden on web and is always shown on Android. Android draws a fence
inside a list item or quote at full width, and also draws a fence implicitly closed by the
end of its list item or quote, which the web keeps as code.

Validation: shared corpus `tests/fixtures/diagrams.json` (parsed models and layout
signatures must match exactly) in `apps/web/tests/diagram.test.ts` and `DiagramCorpusTest`;
browser journeys in `tests/e2e/chat-rendering.spec.ts` (Chromium and WebKit);
`DiagramMarkdownTest` on Robolectric and `DiagramDeviceTest` on Android 16 (native drawing
in both themes, closed-fence streaming, source/copy, node links, pinch/pan/double-tap fit,
and a readable PNG shared through FileProvider). The corpus also covers cyclic hierarchies,
long titles, large pie legends and single-participant notes; both platforms check text and
path bounds and a deterministic measurement budget for long labels.

## Project and skill lifecycle through the capability registry (B3, #418)

Both apps use generated Rust contracts and HTTP clients for project source
listing/import, the skill library, bundle/file reads and edits, archive import/export,
deleting skills and source status/update/forget. Their existing screens and native
pickers are unchanged. Web uploads raw blobs; Android uploads bytes selected with
the system document picker. These are the bounded raw transport of
`stage_skill_upload`; both agent tools can stage the same bytes as base64.
Archive exports use revision-pinned 512 KiB chunks on all surfaces, below the tool
result limit. HTTP, public MCP and `cairn_installation` invoke the same registry.
An execution must already hold the source instance grant; installation management
never supplies it and importing never changes project, skill or plugin grants.
Owner-only UI writes and source access remain owner-only. No visual or feature
difference between web and Android is introduced.

## Local disk status (ADR-0083)

Web and Android show local disk usage and integrity and disk-space warnings.
The run's storage mode is `vm-image` for a Firecracker conversation, shown as
“Local VM disk image” / « Image disque locale de la VM », and `native` for a
native one, shown as “checkpoints between turns” / « Sauvegarde entre les
tours ». HTTP, public MCP and `cairn_installation` expose the same local run
storage payload and disk reserve controls.

## Skill suggestion frequency (2026-10-27)

Web and Android prefer frequently invoked skill names in `$` suggestions, within
the existing text relevance groups. Both use server `usageCount` from delivered
messages in the last 1,000 submitted messages and refresh it when opening the menu.
Counts are shared across devices and installation members; no local usage store
or platform difference. Access filtering, project shadowing and unused-skill
tie-breaks remain. Public MCP and `cairn_installation` expose the same counts through
`list_skills`, with their existing authorization checks.

Reference: web commit `2e9868233295af713eede804c7d70b9f514df04b` (v0.21.12).
This audit compares user actions and information, with native Android presentation.
It does not assert pixel equality between a browser and Material components.

## Account access to agents (ADR-0075)

The owner chooses which members may use each agent from a **Who can use it** /
« Qui peut l’utiliser » section of the agent page, on web and Android: the owner row
is fixed (« Toujours »), every member has a switch that applies at once (outside the
profile draft), and the section explains that the agent acts as a role and warns
when the agent manages the whole installation. Members come from the Beacon's
sharing list; the installation keeps, per agent, the accounts allowed in their
current membership. Loading, empty and unavailable states match; the overview row
shows a « Vous seul » / “Only you”, « Partagé » / “Shared” or « Indisponible » /
“Unavailable” chip with the member count and the first allowed members' emails, and
says it is checking the members while access loads. A new agent is the owner's alone.
Members see the agents they may use when starting or scheduling a conversation.
The Clock editor uses the same creator and agent checks as other hook rules.
Membership or agent access changes are checked when saving a rule and launching it.
The browser sharing journey covers member schedule creation, access changes and
launching a creator's schedule. `RulesCreationCases` covers the native editor on JVM
and Android devices. Both apps label the UTC fallback when their time-zone database
cannot format a schedule's saved zone. Both apps show completed schedule runs in rule
history and open their conversations from the recorded start action.
A conversation they cannot direct shows a read-only notice, a disabled composer and
questions waiting for someone with access. Asking a side question and implementing a proposed plan also require access, including when access is removed while the view is open; retained side-question answers stay readable. Attachments and the assistant picker are
disabled there too. Context compaction is unavailable in the header and conversation
menu. Android dismisses its open compaction confirmation when access is removed;
web disables confirmation. Renaming remains available to these members on both
platforms. Losing access also dismisses an already-open question dialog,
so its answer and withdrawal actions are unavailable. A quota or coding-agent switch
card still says why the conversation stopped, without its actions. Pending invitations
are listed without a switch, and run workspace cleanup is offered only with access to
the run's agent. Both apps offer cleanup for stopped executions with managed
linked Git worktrees, including multi-project and older single-project
executions. It preserves local Git clones, whose branches can hold unique commits.
Cleanup requires that Git can check every managed workspace and
that recovery, scheduled continuation, queued input and questions are resolved.
Both run pages show a pending continuation while the last turn is completed
and offer the stop action. Both apps
reload a member's usable agents every 30 seconds while
shown, when they come back to the foreground and after a refused change. Question
notifications reach only the owner and the members who may answer them. A failed lookup leaves the last confirmed access in place and shows a refresh error.

Platform differences: web labels are English and Android labels French; Android
shows the switches in a Material card list. Per AGENTS.md, giving and removing access
is owner-only on web/Android and excluded from public MCP and `cairn_installation`;
both tool surfaces read it through `list_agent_accounts`. The apps' `GET /usable-agents`
only shapes what a member is offered; it has no tool equivalent because the public MCP
and `cairn_installation` act with the owner's reach. Validation: the
`agent_access` Rust suite, browser `beacon-sharing` journey, web `agent-use` unit
tests, Android `AgentPeopleTest`, `MemberConversationTest` and `AgentPageCases` (JVM
and device), and the Beacon `notifications` suite.

## Node health and fleet summary (2026-10-28)

Both apps summarize the fleet (connected machines, slots in use, machines needing
attention) and give each node one health state with a short reason: ready, full,
busy, reserved, paused, updating, setup needed, needs attention, offline or
revoked. Failed updates or privilege changes and an agent's pending privilege
request count as needing attention; a runtime not yet ready without a reported
error, as after a budget change, is getting ready. The built-in runner needs
attention, and leaves the connected count, when its last usable report lags
machines the server reports online by the heartbeat timeout, or stays unchanged
for a minute of device time (it is refreshed on every listing when healthy); a
runner already stale when the page opens is found within a minute, and device
clock offset never matters. A runtime unready without a reported error reads not
ready, then needs attention once successful listings have seen it so for five
minutes. The fleet summary is computed by the shared `fleetSummary` on both
platforms. Native execution switched off with trusted people chosen reads paused;
a built-in runner no agent may use reads setup needed but is not counted as
needing attention. The first blocker wins, in the same order on both platforms
(`nodeHealth` in `packages/contracts/nodes.ts` and `data/Nodes.kt`); the
diagnostics list keeps its reasons, gains the stale-runner one and dates offline
machines with the same server-time reference when one exists (an online machine,
or a runner contact that changed while watched), and with the device clock
otherwise. Free slots and slot totals follow the runtime pool, as placement does.
Both lists show the runtime, agent identities and the reported RAM and disk
usage as percentages with meters, including on phones. Offline machines and
silent runners show their last measurements only in the details, marked as
historical. Web rows reflow below the table heading breakpoint and open a side
panel (Overview, Access, Storage, Settings). On Android, tapping a machine card
expands it in place. Configure and Storage come first, followed by shared
budgets, access and diagnostics, with revocation in Administration. The fleet
summary switches to one metric per line when text needs more room.
Health is derived from the existing `list_nodes` inventory,
already returned by public MCP and `cairn_installation`; no capability, grant or
command changes.

## Node priority drag and drop

Both apps let owners drag a node priority handle onto another row, then save the
agent's draft as before. Up/down buttons remain available for keyboard and
accessibility use; cancelling a drag leaves the draft unchanged. Web handles use
pointer capture for mouse, pen and touch; Android handles use native drag gestures.
This changes the presentation of existing ordered `nodePriorities`, already
editable through public MCP and `cairn_installation`; grants and placement rules
are unchanged.

## Quota waits in the Fil

Automatic quota waits, including admission waits and exhausted accounts, appear
with scheduled resumptions for conversations and missions on both clients. Web
shows “Waiting for quota”; Android shows « En attente de quota ». No reset date is
promised: undated waits follow dated resumptions and display availability rather
than a countdown. Questions, failures, pauses and exclusive suspensions retain
their existing priority. The conversation list now includes `accountWaitReason`
and `accountRequired` in HTTP, public MCP and `cairn_installation`; existing grants
are unchanged. Validation: Signal presentation tests, browser Fil quota journey,
and Android Signal journey.

On a saved Codex quota failure, the web and Android cards explain that Resume
can use another available Codex account. Both keep the same session and route
the request through normal account selection, as does `resume_run` in public MCP
and `cairn_installation`. Switching coding agents remains a separate action.

For a manual stopped-chat resume, both clients keep an untouched blank model as
inherited, including when only speed changes. `preserveModel` distinguishes that
request from the existing empty-model request that resolves to the catalog
default. A failed turn that stopped before any process launched returns a
person's message to them instead (ADR-0091), and resuming it is refused; messages
from rules, agents and plugins are held behind a pause. Web keeps its picker dialog; Android uses a Material
bottom sheet.

## Feature map

Automatic agent placement: both apps offer VM only, native only and automatic
placement, with an ordered node preference list per agent (move up/down, remove,
add an authorized node). Preferences do not grant access; unavailable preferred
nodes fall back to other authorized capacity. Existing conversations retain their
environment until explicit migration. Web uses English buttons; Android uses
French Material controls. Public MCP and `cairn_installation` expose the same
generated `access.backend` and `nodePriorities` through agent create/replace.

Native disk capacity: web and Android show the same `list_nodes` disk-accounting
breakdown of local usage, unused disk allocations and host free space.
Both show cumulative bytes newly deduplicated since controller startup on supported
pools and an estimate of free slots covered by 8 GiB allowances before staging.
Public and installation MCP expose both optional values through list_nodes.
Android uses French Material text; web uses an English capacity section.
Both explain overlapping figures. VM nodes omit the breakdown.
In queued conversations both clients display the manager's `accountWaitReason`
verbatim for capacity waits, including the node, limiting resource and any
measured disk shortfall in decimal GB.
The public MCP and built-in installation tool return the same inventory fields.

| Area | Native Android implementation | Validation |
| --- | --- | --- |
| Installation subdomain | When enabled, Settings → Installation → Web address and Android’s Réglages → Configuration → Adresse web de l’installation let only the owner change the Beacon slug. Both explain redirects and browser draft storage. Web opens the new origin. Android also offers the editor on its offline and update-required screen, updates its selection in place and keeps using the canonical Beacon origin and UUID for requests. Like renaming the installation, this requires a Beacon account session outside public MCP and `cairn_installation` grants. | Beacon `installation_hosts`, web `beacon-location`, Chromium/WebKit `installation-subdomains`, shared JVM and device `CairnAccountCases` |
| Beacon account actions | Sessions, sign-in methods, invitations, members, MCP authorizations and notification devices stay in web and Android with their existing account proofs and native presentation. Per the owner arbitration (#395), they are outside public MCP / `cairn_installation` parity. Both apps retain generated account method calls and models; the response now contains only `methods`. Account reads stay at Beacon independently of installation transport. See `docs/BEACON-CAPABILITIES.md`. | Shared Rust/TS/Kotlin contract corpus, Beacon account/security tests, both tool catalogue exclusion tests, browser account/provider journeys, `NativeAccountCases` on JVM/device |
| Typed project lifecycle (#402) | Web and Android use the Rust-generated project model, settings and clients for listing, creating, replacing with the expected revision and deleting. Both keep the editor open on a conflict, preserve creation identities across uncertain responses and retain plugin import as a separate operation. HTTP owner writes, public MCP read/manage scopes and live installation grants remain unchanged. Platform difference: web dialog in English; native Material editor in French. | Backend projects, project_workspaces, creation_retries, http, agent_grants and installation_mcp; generated Rust/TS/Kotlin corpus; workspace/UI project browser flows and ResourceSaveCases on JVM/device. |
| Relational agent permissions (#404) | Both apps retain the generated permission/settings/preview contracts from A2 and the same owner review, expected-revision conflict and native presentation. Null means all resources; empty lists mean none. Nodes and plugin screens show read-only lists projected from the authoritative relations. Resource technical settings cannot overwrite exclusivity. Public MCP and `cairn_installation` use the same profile commands and retain explicit refusals for permission expansion and sensitive owner approvals. No agent confirmation flow is added. | `agent_grants`, `plugin_agents`, `native_nodes`, `exclusive`, `discord`, `installation_mcp`; shared contract corpus, agent access browser journeys and AgentPage/AgentEditing JVM/device cases. |
| Typed node inventory and enrollment (#410) | Both apps consume the Rust-generated inventory, capabilities, budgets, configuration revision, enrollment, storage policy and native privilege contracts. A stale configuration keeps the editor open; heartbeat observations retain its revision. All storage policy fields are editable in both apps. A saved policy is applied to the node at once; when the node does not confirm it, it retries on health updates, with the same saved-but-unconfirmed error in both apps. HTTP, public MCP and `cairn_installation` use the same command registry. Machine credentials, certificate pinning, single-use codes, current native owner proofs and backend identity remain unchanged. Web keeps English dialogs; Android keeps French Material editors. Placement, reservations and publications remain at their A10/A11 boundaries. | `nodes`, `native_nodes`, `relay_startup`, Beacon `node_channel`, both tool parity suites, Rust/TS/Kotlin node corpus, node browser journeys and `NodePlacementCases` on JVM/device. |
| Activity pages | Both apps show one summary per consecutive run of tools in chat and open the last 30 steps. This also applies to the inline web subagent preview. Android opens the full subagent sheet directly, as before. Previous and newer pages keep a reading anchor as calls arrive. Each read step opens up to 30 detail cards. Android uses French Material buttons and reuses unchanged call presentations. Public MCP and `cairn_installation` already page the same activity via `read_chat_activity` with read access. | TimelineTest, HistoryScrollDeviceTest, activity tests, live and chat browser journeys, installation_mcp |
| Compressed conversation history | Web and Android negotiate HTTP compression through the relay and gzip on the direct DataChannel; both direct clients decode gzip and retain the 8 MB decoded-response limit. Older browsers without DecompressionStream request identity. History windows share a 256 KiB gzip event budget, at most 1,000 events, and a 4 MiB decoded ceiling; a single oversized event remains whole for cursor progress. The opening window counts 300 summarized events or five user messages, and forward batches 100 summarized events, within their raw-byte limits (see Summarized activity). Public MCP and cairn_installation read complete events through read_run_history, retaining their existing bounded previews and chunked full-content reads, and opened activity through read_run_activity. SSE stays uncompressed so live events arrive promptly; direct streaming paths, including shared and private artifact files and their JSON errors, request identity; the installation also forces identity on direct streams. Both readers retain a visible row's offset when older pages arrive; web corrects missed native anchoring after a large prepend, Android retains its lazy-list item key and offset. | Web direct-transport tests; Android DirectTransportTest; backend live, relay, mcps and installation_mcp suites; browser/network qualification. |
| Typed events and history (#407) | Both apps use Rust-generated durable event and history-page models; run windows use the generated `readRunHistory` GET client. UI windows carry summarized activity whose details are read when opened (see Summarized activity); tool windows use bounded previews with full chunked content available. Connection-local text deltas, durable cursor/history revisions, encrypted caches, backwards pages and native presentation stay unchanged. Public MCP and `cairn_installation` share typed forward pages, explicit complete/truncated event previews, full digest-pinned UTF-8 reads and the backwards-window capability. Chat/wait/artifact payload interpretation remains with C1–C4 and its owning conversion tickets. | Shared Rust/TS/Kotlin corpus; live, durability, store_notifications, worker, mcps, installation_mcp and chat_process; browser live/reconnection/history journeys and Android live/cache/paging JVM/device journeys. |
| Typed run actions (#406) | Web and Android use generated run, retry and snapshot models and generated queue/retry/cancel/cleanup calls. Resume retains the same run, chat history, session, workspace, attachments and checkpoint generation; retry creates a new run. A stopped chat resume may select model and reasoning from the saved provider, plus Codex speed, while requiring the current run and turn identities. The picker tracks an explicit model-default or effort choice separately from its raw value, so untouched inherited blanks stay blank and a same-model default choice can replace a saved effort. Model, provider, route, draft and saved-turn changes clear stale intent; speed changes do not. Both pickers submit the effective displayed speed: if a saved Codex tier is no longer offered, they show and submit Standard. At the API, empty Codex speed inherits the saved request, while explicit `standard` selects Standard; non-Codex speed remains empty. Web uses a picker dialog and radio chips; Android uses a native Material bottom sheet and filter chips. Public MCP and `cairn_installation` dispatch matching run/chat resume operations with their existing grants and identity checks. Cleanup keeps the existing retained-disk and dirty-worktree refusals. | Shared run/chat contract corpus and `chat_resume_selection_keeps_saved_identity_and_reaches_the_worker_plan`; web same-provider resume journey in `tests/e2e/chats.spec.ts`; Android `BackgroundWaitCases.savedCodexQuotaResumeUsesExplicitSameModelDefaultEffort`, `savedCodexQuotaResumeKeepsExplicitEffortOverModelDefault` and `savedCodexQuotaResumeClearsDefaultIntentWhenReturningToConversationModel` on JVM/device |
| Automatic agent recovery | Both clients show a local countdown, five-attempt progress, expandable reason and cancel action in conversation and run views. Web uses English and Android French. Cancelling pauses the conversation or stops the run through existing authorized actions, also available to agents as `stop_chat` and `cancel_run`. Startup recovery preserves the pending message and workspace; account and fencing waits take precedence. | `run_retry` policy and worker restart/startup/budget/cancellation tests; countdown/cancel browser journeys; shared `RetryNoticeCases` on JVM and device |
| Node privilege mode | Web node details show Native protected / Native administrator and a preview dialog; Android uses Natif protégé / Natif administrateur and a native Material sheet. Both preview affected agents, conversations, rules and trusted people, explain real host sudo, controlled interruptions and root's cooperative limits, require owner confirmation, and display effective mode separately from pending/applied/failed state. A node without a privilege report displays an unconfirmed effective mode. Each affected rule appears once even when it can start multiple affected agents. Both retain files/history and explain that returning to protected does not clean or restore the machine. Agent permission and node trust editors explain administrative host access; all-node/future grants require a node review. Conversation execution details distinguish the last attempt's mode from the node's confirmed mode, show pending/failed confirmation and blocked placement, and refresh the observed state while open without replacing unsaved placement choices. Both native removal commands delete Cairn-owned sudo policies before the account; protected startup removes owned rules for its username across older UID filenames. Public MCP and `cairn_installation` share `change_native_node_mode` and list observable state; delegated elevation requests await owner review. | Native backend and shared MCP admission regressions, browser node-mode flow, shared Compose node-mode cases and disposable native-runtime CI. |
| Codex speed | Both clients show a Speed / « Vitesse » row in the chosen Codex model's card of the shared picker: the inherited default (agent's or conversation's speed, otherwise Standard: Cairn never claims Codex's catalog default, which its app server does not apply), Standard and each tier the catalog lists for that model, named and described with Codex's own words plus a link to OpenAI's usage rates; a tier not every signed-in account confirms says so. The speed is kept across model and reasoning changes, cleared when switching to Claude Code or OpenCode (which say they have no speed setting), saved on agents, sent with each message, restored when editing a queued message and shown on queued messages. A speed the chosen model lacks is flagged and never claimed by the trigger; before each turn the run checks the speed against its Codex process model list, and the conversation shows a notice when the turn runs at Standard (“This turn runs at Standard speed” / « Ce tour passe en vitesse Standard »), when Codex cannot confirm the speed (“Speed not confirmed for this turn” / « Vitesse non confirmée pour ce tour »), or when Codex lists it and the turn asks for it (“Selected speed requested for this turn” / « Vitesse choisie demandée pour ce tour »), once per message and outcome; the picker label says a speed not every account confirms is requested, and queued messages and the Android agent overview always call a faster speed requested (“Fast speed requested” / « vitesse Fast demandée »). Android uses Material filter chips in its bottom sheet and a gauge vector; web uses radio chips in its dialog and the Lucide gauge icon. No parity difference beyond presentation; the same values reach the public MCP and `cairn_installation` (`list_models`, agent and message `speed`). | `SpeedsTest`, `ModelPickerTest.speedIsKeptAcrossModelsAndOnlyClaimedWhereCodexOffersIt`, `EngineStatusTest` / web `engine-status.test.ts` Standard-speed notice, web `speeds.test.ts`, `agent-access.test.ts`, `models.spec.ts` speed journey, backend `codex`, `chat_process` and `installation_mcp` speed tests |
| Agent diagnostics | Both clients show the agent process's stderr as an “Agent diagnostic” / « Diagnostic de l’agent » step with its text as written in a code block, The installation removes styling as a stream, including across long fragments. The installation no longer adds the agent process's own `cairn_performance` records to the run: it writes them to its log. | `ActivityPresentationTest`, web `activity.test.ts`, worker output tests |
| Conversation opening and compact streams | The conversation list arrives whole once per connection. Subsequent batches carry changes in `chatChanges`. The stream carries the conversation’s run in its own field. Both clients request gzip event streams on the direct DataChannel (`x-cairn-stream-encoding: gzip`) and decode each flushed chunk as it arrives; relay SSE stays uncompressed. Every saved conversation shows at once: an outdated one says « Updating… » / « Actualisation… » immediately, a current one only after a second. A conversation never saved opens on the outline of a conversation under the header the Fil names (web after 200 ms). Saved conversations no longer store the list or the duplicated run; both caches hold up to 60 conversations within 20 MiB. A conversation that leaves the server's list loses its saved copy on both platforms, with the session's saved run logs (a run does not name its conversation), and is never saved again while the page or app is open; against a list another web tab saved, the web spares a conversation created within 10 seconds of the newest one the server lists (server clock), a case Android, with one list stream, does not have. Platform differences: the web saves the list once apart from conversations, Android keeps it in its list stream's saved copy; the web reads a saved conversation from storage when a Fil row is hovered, focused or pressed, Android reads it when the page opens. On Android a cached pager preview opens its stream only when selected. Public MCP and `cairn_installation` are unchanged: they read conversations and history through their existing operations, not live streams. | Backend `compact_streams_send_the_list_once_then_only_changed_conversations` and `relay::stream_encoding_tests`; web `live-state`, `history-cache`, `use-live-run`, `live-connection` and `direct-transport` tests, `chat-switch.spec.ts`; Android `LiveTest`, `HistoryCacheTest`, `DirectTransportTest`, `SavedConversationJourneyTest` and `SavedConversationDeviceTest` |
| Server timeline: messages, run cycle, errors and retries (C1) | Both clients render the Rust-generated timeline cards from live batches, history pages and their saved history (cache v2): user messages, replies (with their provider), failures with Cairn's automatic retries, intermediate engine errors, reconnects and their recovery, the engine's own retries, usage limits, engine notices, speed and account notices, background tasks, diagnostics and run statuses. Neither app folds these events any more; the server also tracks the current background wait, its uninterrupted start and task IDs for the subagent bar, including when its card predates the recent window. The conversation shows the cards the server marks prominent, omits replies that only repeat a failure, and the run log keeps every card. Web words them in English, Android in French. A streaming reply receives only its appended text. Public MCP and `cairn_installation` read the same cards with `read_run_timeline`. Android shows a message's delivery time, web its send time, as before. | Rust `timeline` reducer/migration/corpus tests; web `activity`, `engine-status`, `chat-quota`, `live-timeline` tests; Android `TimelineTest`, `EngineStatusTest`, `LiveTest`; `installation_mcp`/`mcps` timeline reads; live suites |
| Gmail plugin icon | Both clients render the Gmail mark in white on red from the shared plugin manifest on plugin lists and detail pages. Android uses a native vector; web uses inline SVG. | Chromium/mobile WebKit `gmail-plugin` journey checks the normalized catalog and rendered logo |
| Gmail publishing guidance | The shared manifest separates branding from audience/publishing status. Both clients explain the seven-day limit conditionally for External apps in Testing, personal-use publication with Google's warning/user cap, and the Internal app exemption from the Testing limit. | Gmail browser journey checks the conditional warning and Audience link; native clients render the same manifest checklist |
| Plugin setup validation and reuse | Editing a setting removes an error for its previous value even when the field does not request form refresh; save still validates on the installation. Presets refresh every changed `refresh` field in order. Shared configurations with secrets remain individually selectable even when visible labels match, and missing optional secrets do not prevent reuse. Both clients follow these same rules with native controls. | Shared `plugin-setup.json` source cases, `PluginsCases.ordinaryFieldsClearStaleErrorsAndPresetsRefreshDependentChoices`, browser TOML package journey, backend optional-secret reuse regression |
| Navigation | Web uses one workspace sidebar on desktop (installation switcher, New conversation, Search, Rules, Runs, collapsible 5-section Fil, account menu and Settings mode with Integrations tabs for Connections/Plugins/MCPs) and a phone dock (Fil / Rules / Settings / New conversation). Android uses a Fil / Rules / Réglages floating dock with an always-available new-conversation button (rail on large windows), grouped Réglages screen (`Espace de travail`, `Activité`, `Installation et compte`) and universal search with direct actions; no workspace-owner decorations. | Workspace and Signal journeys; device review; browser plugin journey |
| Conversation backend migration | Both clients offer an explicit destination and confirmation after the agent profile switches Linux backend. The same fil, history and durable files remain; the next message starts a fresh engine session. Progress and retry errors survive closing the screen. Web uses English copy and Android French Material controls. Public MCP and `cairn_installation` expose the same preview/mutation with live management/native grants. | S3 VM/native roundtrip and interrupted restore tests; MCP authorization regression; Chromium/WebKit migration journey; `NodePlacementCases.backendMigrationRequiresConfirmationAndFollowsItsCompletion` on JVM/device |
| Conversation retention | Owner setting shared with web. Both apps support a delay of 7 days by default, custom whole days or 0 to disable automatic cleanup, and a background disk reserve of 0–4 standard starts per native node, with a default of 2. Confirmation explains irreversible working-environment expiration, including early expiration before work is queued with a positive reserve, while retaining history, uploaded attachments, all artifact versions and shared links. Both clients use a single paragraph to explain expiration, resuming with history and the loss of unpushed changes. Any cleanup retry appears separately. The next message starts a fresh environment with preserved history and an agent warning. An expired conversation can explicitly confirm a backend change to an empty environment with the same authorization checks. Both clients explain the loss of old working files. Explicit deletion still erases the conversation. Android uses French native text, inputs and dialogs. Web uses Settings → Installation and aligns the inline notice with the composer. Android keeps native spacing and shapes. | Backend lifecycle and MCP parity tests, settings browser journey, `ConversationRetentionTest` / `ConversationRetentionDeviceTest`, backend-change browser and shared node-placement JVM/device journeys |
| Typed conversations and messages (A7) | Both apps replace handwritten chat/message/execution/context and quota-option models with Rust-generated contracts and retain their native composers, queues, steering, confirmations and timeline presentation. Message identities persist through direct/relay retries; editing keeps an omitted Codex speed. Pause/stop/resume, compaction, mission conversion, slugs, irreversible deletion, retention and delegated conversations retain their behavior. Public MCP and `cairn_installation` use the same typed commands and redacted reads; tool message pages are bounded, while the apps keep their full frames. Retention policy commands are available to authorized management agents; Beacon account actions remain UI-only. | Shared conversation contract corpus; `chat_process`, `mission_chat`, `conversation_lifecycle`, `creation_retries`, `live`, `installation_mcp`, storage notification and delegation regressions; existing chat browser/device journeys |
| Conversations | Fil home grouped by what needs the user, live work, conversations waiting to resume and recent conversations; one card per scheduled wait in the conversation, placed at the end of the turn that scheduled it, its reason clamped to three lines until expanded; conversations opened from it read in one pager that swipes in the Fil's order; compact chooser from the conversation title with search and date groups; agent and project chosen directly on screen for a new conversation (agent cards and project chips on web and Android). Web retains the current project when the newly selected agent can still use it. Android resets the project when switching agents. | Chat and Signal journeys; browser layout and conversation scope; device switching/search |
| Delegated tasks | An agent with « Délégation de tâches » / “Task delegation” (Droits élevés / Elevated rights, reviewed as a power, removal listed as a reduction) hands tasks to conversations on other coding agents and models. The requester's history shows them as one team card, each row with its coding agent's mark, followed through the delegated conversation's live state (working, question, reported, stopped, failed, deleted); opening a row opens that conversation. A delegated conversation shows « ↳ Délégué par … » / “Delegated by …” in the Fil and its header, linking to the requester. | `SubagentsTest`, `AgentEditingTest`; web `subagents.test.ts`, `signal.test.ts`, `agent-access.test.ts` |
| Coding agent of the latest turn | Both clients mark each Fil conversation and mission with the brand of the coding agent (Codex, Claude Code, OpenCode, Antigravity) that ran its latest turn, which a message may switch from the agent's own; the conversation header shows the same brand in the avatar's bottom corner, moving any status badge to the top. The installation reports it as `provider` on conversations and mission run summaries, and the public MCP and `cairn_installation` `list_chats` summaries include it. Web places the mark before the project in the row's detail line; Android places it at the start of the row's subtitle line. | Backend `chats_and_run_summaries_show_the_coding_agent_of_the_latest_turn`; web `signal.test.ts`; `SignalPresentationTest` |
| Context usage and compaction | Both clients show the latest context occupancy reported by the coding agent: tokens of the latest model request against the model window, the cache share, and whether it is an estimate. A missing window or report stays "window unknown" / "unavailable"; nothing is derived from cumulative usage. Both clients show a divider for Codex and Claude Code compactions and for requested Antigravity ACP compactions. Earlier messages stay visible. Antigravity sessions requiring stream-json cannot compact. A divider whose turn fails or whose run stops before the coding agent confirms it shows as failed or stopped, never as completed. **Compact context** / « Compacter le contexte » asks for confirmation, then starts a compaction as its own execution, never as a message. It is available only when the conversation is idle after a successful turn with a saved session. Otherwise the installation's reason is shown; Android shows it as sent by the server. OpenCode offers no compaction. Web shows the occupancy at the top of the ⋯ menu (Chat details), and the desktop header names it only from 80 % (« Context 88% », « Context ≈ 88% » for an estimate, opening compaction); Android shows it at the top of « Options de la conversation » and in « Détails de la conversation », and, like web on phones, never in the header. Public MCP and `cairn_installation` expose `contextUsage`/`compaction` on chat summaries and the `compact_chat` operation. | Backend `context_usage`, `chats::tests`, adapter fixtures (`chat_process`, `claude`), `installation_mcp` parity; web `context-usage.test.ts` and Chromium `chats-lifecycle.spec.ts` context journeys; `ContextUsageTest`, `ContextCompactionJourneyTest` |
| Conversation deletion (ADR-0041, ADR-0096) | Neither app has a trash view, a trash command or a restore action: the conversation list shows active conversations only. Deleting is confirmed and irreversible on both — web: the list's Delete button or Delete conversation in the ⋯ menu, then « Delete now » in “Delete conversation?”; Android: a swipe in the conversation list or the Fil, then « Supprimer définitivement ? » / « Confirmer ». A conversation opened while it is deleted or being purged (`deleted` / `purging`) shows only the irreversible-deletion notice (web “Permanently deleting conversation…”, Android « Suppression définitive en cours… »: it cannot be restored, its messages and working files are being removed) with any cleanup error. Drafts of a deleted conversation are dropped as soon as either lifecycle is observed, whoever deleted it: web checks conversations it keeps drafts for when they leave the list, Android when it shows the conversation (its drafts live only as long as the app). | Web `chat-list.test.ts`, Chromium `chats-lifecycle.spec.ts` (deletion clears drafts); `MemberConversationTest`, `ConversationLifecycleCases` |
| Quiet conversation header | Desktop web switches conversations through workspace search (Ctrl+K / Cmd+K), without a title chevron. Web search holds its displayed results through a pointer gesture so live regrouping cannot dismiss a pressed action; releasing away still cancels it. Android search keeps native keyed result items and its separate new-conversation action. New conversation actions (the workspace button, C, the palette action and its draft suggestion) start fresh even after an uncertain first send on the same route; late creation, upload, send and error responses stay with the originating composition, preserving a newer draft and its submission state. Both clients keep one header row: the conversation's title (plain text on desktop web, opening the conversation list on phones and Android), its project and, while the agent works, the avatar's turning ring (stopped by a pause, a quota wait or an exclusive suspension). No working label, timer or node name sits in the header, nor a context figure below 80 %. It names a status only when it says more than the avatar: a pause, exclusive suspension, quota or queue wait, a scheduled wakeup, background tasks, or a failed or interrupted response in the error colour. On phones and Android the subtitle otherwise names the project, or the agent without one; the installation and route are named for assistive technologies (web: the conversation button's description, and a tooltip on the connection line; Android: the connection dot's description) rather than in words. The ⋯ / ⋮ menu holds only this conversation's options: its context first (web: with the full title, agent and status, which the desktop dropdown announces with its actions), then renaming, compaction and fullscreen, then « Advanced » / « Avancé » with the connection (and, on web, the execution node for owners when node details apply), then the destructive action: Delete conversation on web, « Arrêter l’agent » on Android, whose conversations are deleted from the list rather than from this menu. New conversations start from the conversation list; search, navigation, appearance and notification settings live in the workspace. Web: a dropdown menu on desktop and a bottom sheet on phones, Delete conversation last; the desktop header names the context from 80 % (« ≈ » when the coding agent estimates it; compaction one click away when the coding agent supports it) and shows the execution node only while it needs attention (storage or capacity waits, node changes and restorations in progress), routine synchronization staying in the menu; a crowded row truncates these instead of covering the actions. Android: the native ⋮ menu keeps its follow, pause, run and stop actions and opens « Détails de la conversation »; the node card stays in that sheet and the Connexion sheet. Web announces a new header status (and a node needing attention) through a live region, leaving countdowns out; Android gives the conversation button the subtitle as its state description, which TalkBack reads with it. Each client keeps its existing status precedence: Android names a pause before a failed or interrupted response and an exclusive suspension before a quota wait, so a paused conversation whose last run failed reads « En pause » on Android and Failed on web, which names a quota wait first and a failure before a pause. | Web `run-status.test.ts`, `context-usage.test.ts`, Chromium `chats-lifecycle.spec.ts` (compact toolbar, phone header, deletion, context at 16 % and 88 %) and `chats-waits-and-teams.spec.ts` (durable waits), `nodes.spec.ts` placement journey; `ConversationPresentationTest`, `ContextCompactionJourneyTest`, `BackgroundWaitCases`, `UnifiedHeaderCases`, `ChatJourneyTest`, `SignalJourneyTest` |
| Renaming a conversation | Both clients rename the open conversation from its menu (web: **Rename conversation** in Chat details, a dropdown on desktop and a sheet on phones; Android: « Renommer » in the ⋮ menu), in a form prefilled and selected with the current title that says Cairn will stop naming the conversation automatically (web: a dialog; Android: a bottom sheet, the platform's form surface, as for adding an account). The title is trimmed and kept within 90 characters, counted in characters (Unicode code points) like the installation, without control characters; saving is unavailable while it is blank, too long (the field keeps the text and says the limit and the current length under it) or the same as the conversation's current title, and a longer existing title stays editable. When saving, both clients read the conversation (`GET /chats/{chatId}`) and send `PUT /chats/{chatId}` with its current revision, so nothing that happens meanwhile blocks the rename: a message, a turn, an automatic title or a rename elsewhere. A title that changed since the form opened, shown live or found by that read, is never replaced unseen: the form keeps the field as typed, names the new title (« The title changed to “X” meanwhile; saving replaces it. ») and the next save replaces it. The installation refuses a stale revision; a revision that moved between that read and the rename is read once more, and a second refusal (« This conversation changed. Reload before renaming. ») is shown in the form without closing it; web returns focus to the field, and an earlier error is not shown again on reopening. The installation also marks the title as the person's: neither the first message nor automatic title evaluation replaces it again, and an evaluation in flight is discarded. The live stream updates the header, the Fil and other devices. Public MCP and `cairn_installation` expose the same `rename_chat` operation (`manage` scope) with the same effect. | Backend `chat_titles::a_manual_title_ends_automatic_titles_for_good`, `installation_mcp::chats_and_plugins::a_renamed_conversation_keeps_its_title_through_its_first_message` on both MCP endpoints; web `conversation-contracts.test.ts`, Chromium `chats-lifecycle.spec.ts` rename journey (desktop dropdown, a turn while the dialog is open, a rename elsewhere while it is open and a title found changed when saving, each named then replaced, a moved revision read once more, a second refusal with focus back in the field, phone sheet); `ContextCompactionJourneyTest` (length explained, a title found changed when saving named without `PUT`, then replaced, a second refusal reported after one more read, error not shown again, trimmed `PUT` at the current revision) |
| Plan turns | Both clients offer a Plan toggle in the composer (web “Plan” button, Android “Plan” filter chip), unavailable to enable for OpenCode (Antigravity plan turns are read-only, without a shell, and refused in a repository that defines Antigravity hooks or MCP servers); selected/restored Plan stays selected and blocks sending on an incompatible engine until the user chooses Codex, Claude Code or Antigravity, or explicitly turns Plan off; queued and delivered plan requests carry a Plan badge (web) / « Plan · » time label and « Plan · aucune modification » queue note (Android); the latest proposed plan shows as a card with **Implement** / **Implémenter**, which queues an ordinary message in the same conversation. Both clients disable this approval while the agent is still working or another request is queued or sending, so approving an older card cannot approve a future revision; Implement also sends the displayed proposal event identity and conversation revision, checked atomically by the shared manager send transaction. A stale approval is refused and refreshed on both clients; uncertain retries retain the same approval and message ID; Both clients offer approval only for the latest completed root proposal; a newer unfinished proposal, including an empty start, invalidates the previous approval. Approval freshness follows persisted completion and user-event order, independently of the folded row position or loading older history. Completed proposals also retain their authored request ID through Claude receipts and Codex history replay: restoring old content after a later clarification never renews approval. Both clients and the common transaction enforce this boundary. Older receipts without an authored request ID retain their content. Approval requires a fresh proposal, including for single-request receipts. Both clients fold receipt/history replays by run, native item and authored request across turn boundaries, retaining the first presentation key and latest completed source ID. Distinct authored requests remain separate; older events without request identity fold only within their turn. Child proposals remain attributed subagent activity on both clients, never the conversation Implement target, even when the spawning event is outside loaded history. A plan request never steers a running turn. The installation enforces the read-only boundary (engine sandbox, no connected third-party MCP servers during Plan, restricted `cairn_workspace` and `cairn_installation`) for every client, including public MCP and `cairn_installation` (`send_chat_message` with `plan: true`). Web uses English copy, Android French Material controls. Draft restoration preserves Plan across navigation/reload on both clients; web installation-origin transfer carries the text and its Plan choice together. HTTP queued edits apply explicit Plan on/off and retain it when omitted. | `chats.rs` plan unit tests; Claude/Codex fixture plan-turn tests; workspace and installation MCP plan-turn tests; `activity.test.ts`; `PlanTurnJourneyTest`; HTTP edit regression; browser Plan/draft journeys; draft-transfer tests |
| Composer | Native expanding text field, attachments, model/reasoning controls, preserved drafts when switching chats, send/queue/steer/stop, IME insets. Web transfers drafts between installation origins with the saved Plan choice. Android keeps drafts in the app. | Chat journey; device keyboard and enlarged text |
| Attachments | ＋ opens the attach sheet (recent photos, camera, photo picker, files). The draft shows a horizontal tray: image thumbnails and file cards with a coloured type badge and the name shortened in the middle, upload progress per file, upload failures retried on the next send, and refused files (over 10 MB, or 40 MB per message) that block sending until removed. Sent and queued messages show their files above the bubble: an image mosaic (+N beyond four), document cards picturing a PDF's first page or a text file's opening lines, and one-line cards with page or line counts. Tapping opens a full-screen viewer that pages through the message's files with a filmstrip; a long press saves, shares, copies an image or attaches the file again. The file families, their colours and the server `?preview` / `?summary` endpoints are shared with the web (`apps/web/src/attachments.ts`) | `AttachmentPresentationTest` mirrors the web family table; `AttachmentViewsTest`; `ImagePasteCases` |
| Claude Code default model | Both clients name the default model in its choice when known, using the resolved identifier if the CLI cache and description are absent. The saved choice stays empty (follow Claude Code), including after selecting another model and returning to default. Web uses an English menu and Android a French native sheet. | Claude catalog metadata regression; Claude browser journeys; shared `ModelPickerCases` on JVM/device |
| OpenCode Go usage | Both clients show the rolling, weekly and monthly quota percentages and provider reset times in account details. The shared backend accepts the current nested Go response and the original flat response. Auto skips a currently exhausted subscription and retries it after capacity returns. When the provider reports Use balance, the setting remains read-only and is explained in English on web and French on Android; it can allow paid Zen credits after Go limits. The current endpoint omits this setting. Other API-key providers retain unavailable usage. | OpenCode Go HTTP/account selection tests, OpenCode browser quota journey, shared `OpenCodeGoUsageCases` on JVM/device |
| OpenCode model access | Web and Android keep the current conversation’s model and reasoning after opening/reloading; catalog explains provider access checks and labels provider defaults. A regional Privacy refusal offers OpenCode settings, retry in the same session, or a new conversation while preserving the failed one. Both clients show the shared admission reason for an incompatible model connection instead of a quota card; delegated tasks reject unavailable routes before creating a conversation. Android uses French native controls and Custom Tabs. | OpenCode browser journeys; shared ChatProvider cases on JVM/device; pinned-native session resume and startup deadline/cancellation tests |
| Coding agents without an account | The model catalog reports `connected` for an enabled, signed-in account or a usable legacy Codex host login. HTTP, public MCP and `cairn_installation` share the catalog, and `task_models` reports the same status. Both clients treat a failed availability lookup as a failed check. Both clients check connections independently of model discovery before offering a new choice. They keep the saved assistant and model visible when its connection goes away. The compact row names the unavailable assistants and links owners to Connections. Web opens a new tab and keeps the draft in its original tab. Android opens Connections above the draft so Back restores it. | `models.spec.ts`, `ModelPickerCases` on JVM and Android 16, and the backend `list_models` parity test |
| Model picker ordering and merged defaults | Codex preserves its native newest-first `model/list` ordering with the default first, OpenCode sorts versions newest-first within each family, and Claude Code reads `defaultReasoningEffort` from `state.thinking_by_model`, `runtime.default_effort` and `Recommended`/`Default` badges. Both web and Android promote the active default model to the top as a single card (merging Claude's `default` and matching family alias without hiding distinct non-default aliases) instead of duplicating it, offer a discreet follow-default toggle (ON by default) in agent settings to choose between following the default and pinning the concrete model (including Claude's `[1m]` `resolvedModel` when unaliased), and merge known default reasoning and speed values directly into the real options instead of separate default chips (retaining a selectable default speed chip when an inherited non-standard speed is not offered by the selected model). When a model's default reasoning is unknown, web keeps one `Default` chip and Android places `Par défaut` at stop 0 of the slider rather than highlighting the lowest effort. Both label `persistent` (`Persistent` / `Persistant`). Public MCP and `cairn_installation` return the same ordered `list_models` catalogs with unchanged contracts and authorization. | Backend `codex.rs` (`models_are_paginated_cached_and_keep_last_known_options_when_codex_is_down`), `opencode_runtime::tests`, `claude_session::tests`; Android `ModelPickerCases`, `ModelPickerTest`, `BackgroundWaitCases`, `ChatProviderCases`, `ChatJourneyCases`; browser `models.spec.ts`, `chats.spec.ts`, `claude.spec.ts`, `opencode.spec.ts`, `antigravity.spec.ts` |
| Antigravity coding agent (ADR-0090) | Both clients list Antigravity (Google’s `agy`, Gemini mark from Simple Icons) beside Codex, Claude Code and OpenCode in Connections (Settings → Integrations → Connections on web; Réglages → Connexions on Android), the coding-agent pickers, coding-agent native defaults (Settings → Installation → Coding agent defaults on web; Réglages → Paramètres et accès → Configuration des agents de code → Antigravity on Android) and conversation brands. An account connects in one of three ways: a Gemini API key; Google Cloud credentials (service-account or `authorized_user` JSON pasted or picked from a file, optional project and region, sent as one JSON string `{"credentials","project","location"}` in the account key, a blank project/region left to the server, which defaults the region to `global`); or a Google account, whose sign-in starts only after a confirmation repeating that Google’s Antigravity terms forbid consumer sign-in from third-party apps and may suspend the account, then follows the Claude-style Google link and pasted authorization code; trying again after a failed sign-in repeats the same confirmation. Key and credential accounts replace their key or credentials; a Google account reconnects by signing in again behind the same warning. The owner can check an active Google account’s quota with the existing Connections usage button. Both summaries show the Gemini Models five-hour and weekly bars with their periods and percentages when available. Both account details show the remaining percentage and reset time by model group, flagging stale readings and failures. Agents with installation management access can read the latest snapshot through either MCP interface. Key and Google Cloud usage remains in the provider dashboards. Quota snapshots are informational, and accounts keep the user’s order like OpenCode, the agent requires YOLO access (server rule), the model picker allows no model (the leased account kind's default then runs) and offers reasoning levels but no speed, the account row shows a Google account's email, Plan turns and side questions are available, and the native form labels `enableTerminalSandbox` and Antigravity’s managed settings. Android shows the three connection kinds as native radio cards in the shared account sheet, a Material confirmation dialog, French copy, and coding-agent tiles two per row; it does not call the account-providers endpoint for Antigravity since its kinds are fixed. | `AccountsJourneyTest` (Gemini key, Google Cloud composition, Google warning/sign-in/reconnect), `AntigravityAccountsTest`, `ModelPickerTest.antigravityChoosesAModelWithReasoningAndNoSpeed`, `SpeedsTest`, `AccountsDeviceTest.antigravityGoogleQuotaAppearsAfterAnExplicitRefresh`, Chromium and WebKit `tests/e2e/antigravity.spec.ts` |
| Delivery | Initial send and initiating run message appear in transcript; only waiting follow-ups appear in queue, held behind a scheduled wait; acknowledgements deduplicate optimistic messages; submission retries retain their UUID only for the same chat, queued-message edit and content, and starting a new conversation clears the attempt and its error (Android already scopes its key by chat/edit; its errors are an app-wide dismissible notice cleared by the next action); question responses use the same server privacy redaction for HTTP/MCP and SSE, including queued/sending secret replies and answer maps | Six presentation regressions; existing message/network cases |
| Delivery receipts and recovery | Implementation approvals require a fresh review of the current plan and only offer dismissal. Web and Android label pending steering and foreground Claude subagents, then show the acknowledging agent on the message. A queued conversation waiting for a node explains automatic recovery. “Delivery unconfirmed” / « Livraison non confirmée » shows text and attachments, including image-only requests. Resend queues one copy with all its files and settings. Dismiss hides the shared notice. Neither changes the draft or lifts a pause. Returned drafts remain author-only. | Both MCP endpoints and the apps use `resolve_chat_delivery`. Covered by `chats-lifecycle.spec.ts`, `chat-attachments.spec.ts`, `ConversationPresentationTest`, `ImagePasteCases` and `installation_mcp`. |
| Failed turns and steering (ADR-0091) | A failed, interrupted or stopped turn no longer leaves a paused queue to resume: the messages a person wrote that it never delivered come back to that person's composer only (`returnedTo`), ahead of any draft, with their attachments, and are withdrawn from the conversation by their author only; messages from rules and agents, answers and messages the agent may have received stay queued behind a pause. The server's `turnReturned` decides whether the quota card and the OpenCode retry are offered; the restored composer keeps the message's plan request and agent choices. The next message starts a new turn; a turn whose message came back cannot be replayed, and saving an edit keeps a queued message's mode. After a Stop or failure, the next message resumes an empty paused queue; a queue paused after a successful turn keeps holding messages, and a waiting message is sent rather than replaying the stopped turn. While the agent works, the main send button steers the turn (“Send now” / « Envoyer maintenant ») and a clock button queues for the next turn (“Send after this turn” / « Envoyer après ce tour »; web also Alt+Enter); a message changing the coding agent, model, reasoning or speed, or a plan request during a turn that can change files, is queued instead. Web uses English, Android French; no other difference. Public MCP and `cairn_installation` send and steer with the same commands; a returned message is withdrawn only by its author, from the apps or the public MCP they authorized. | Backend `chats` settle, held and withdrawal tests and `hook_rule_conversations` failure gate; web `chat-delivery.test.ts` (returned messages, restored composer, resume on send) and `chats-lifecycle.spec.ts` stop journey; Android `ConversationPresentationTest` (same helpers), `ChatJourneyCases`, `ConversationLifecycleCases` |
| Queue and questions | Withdraw an obsolete question without answering (web: “No longer needed”; Android: “Ce n’est plus utile”); an explicit completed outcome (reported only to clear an earlier blocked report, ADR-0099) removes pending prompts on both clients, and a turn ending without an outcome or scheduled wait removes those asked in earlier turns (plan turns keep them); ordinary turn boundaries and coding-agent changes preserve common questionnaires. Agent tools list and withdraw questions in the current conversation. Queue strip next to the composer (first follow-up visible, expandable), pause/resume, edit/remove/steer, single/multiple choices with optional bounds, selection counts with guidance for missing/excess choices, unsupported legacy option formats held with an installation-update explanation and withdrawal available, independently retained comments or text-only/private answers, visible recommendations without preselection, immutable submitted answers with readable labels and comments in conversation history; common async questionnaires persist across turns/provider changes and retire on an explicit completed outcome | Chat journey; `QuestionWithdrawalTest` / `QuestionWithdrawalDeviceTest` (withdrawal and multiple-choice/comment submission); web `questionnaire.spec.ts`; network/Compose suite |
| Side questions | While Claude Code, Codex or Antigravity works on a reply, ask a general question from the conversation panel even before the first reply, or ask about a passage selected in an agent reply (web: a floating “Ask about selection” button; Android: “Demander à côté” in the native text-selection menu, per Markdown block). Replies carry no per-reply ask action; a reply's question count reopens its questions, and asking from that filtered panel is about the whole reply by default. Claude answers from its current context, denying requested tools, beside the running turn; the question never steers it, joins the queue or enters the history. Both apps disclose that operator-managed hooks may run before a denied Claude tool call and have side effects, that Codex answers in a single reply and fails the question rather than run a tool it attempts (an enabled web search can still run, read-only, on OpenAI’s servers), and that Antigravity answers from the conversation recorded up to its last finished step. The thread floats on desktop and fills the screen on mobile. Tapping the excerpt inside a question returns to the original reply. Each reply retains its count and the conversation panel shows pending and unread status. Both apps let the user switch a reply-focused draft to a general question while keeping its text. Both apps identify the reply by its stored event when native item IDs repeat, and preserve the focused reply when asking another question. An open reply-filtered panel follows later snapshots of that same reply, including questions anchored by agent tools to a newer snapshot, without following a reused item ID in a later attempt. It marks only its visible answers as read. Pending questions can be withdrawn. OpenCode conversations never offer the action, nor do Claude Code releases before 2.1.308 or Codex releases before 0.172.0 (ADR-0093), nor does a reply that is starting, stopping or compacting, or a conversation between replies; the panel, when earlier questions open it, says why. Answers and failures are announced to screen readers (web live regions, Android polite live regions). Platform difference: the web shows the server's `sideQuestionReason`; Android words the same reason in French from the server's `sideQuestionUnavailable` code; a refused ask or withdrawal (too many waiting questions, a reply that just ended) shows the server's error text, as other server errors do. When an excerpt targets a reply outside the loaded history, the panel reopens on it and says so. Public MCP and `cairn_installation` expose `list_chat_side_questions`, `ask_chat_side_question` and `cancel_chat_side_question`. | Backend `side_questions` unit tests, Claude adapter side-question tests, installation MCP side-question regression; Codex adapter side-question tests, `native_side_questions` CLI qualification; Chromium/WebKit `side-questions.spec.ts`; `SideQuestionTest` / `SideQuestionDeviceTest`; `MarkdownSideQuestionTest` |
| Subagents | Subagents started together form a team card in the conversation and the run log (state, current step or report, elapsed time); each opens its full activity (prompt, steps, report, nested teams) in a sheet with one tab per teammate; the conversation panel lists working subagents. The open panel replaces the working indicator when the agent only waits for them. A queued message no longer moves the controls during a press. The press opens on release when it ends over the visible control where it was pressed or where it is now, within the platform's touch tolerance (on the web 16 px for touch and pen and 1 px for a mouse, whose coordinates WebKit truncates; on Android the minimum touch target, plus touch slop around where it was pressed). The web decides every mouse press on release, and a touch or pen press on release only when its control moved or no longer lies under the release point (a chip that shrinks lets its neighbour slide under the finger); an unmoved touch or pen tap stays the browser's own click, as before, unless the control moves or another control slides under the release point before that click arrives, when the web opens the activity itself (WebKit may instead send no click at all, so that tap opens nothing, as before). After a release it decides, it ignores the mouse events and click the browser then sends to whatever moved under the pointer; Android replaces Compose's tap on the drawn control, which cancels as soon as the finger leaves the moved control, with one that behaves as Compose's tap while the control's origin stays put (even if it resizes or the row clips it differently) and, once it moved, cancels only when the finger leaves both the visible control's touch target where it is now and the area within touch slop of where it was pressed, judging the release by that same rule; it keeps the Surface's keyboard and accessibility activation; a press that starts in a chip's minimum touch-target band, outside its drawn edge, keeps Compose's tap. A swipe on the chip row scrolls it and a tap that stops its fling opens nothing on either client; the web recognises that tap as a touch or pen press within 100 ms of the row's last scroll and leaves it to the browser, which sends no click (observed in Chromium; WebKit and Firefox unverified) | `SubagentsTest` mirrors the web subagent cases; `SubagentViewsTest`; `SubagentJourneyTest` / `SubagentDeviceTest`; web `press.test.ts`; browser subagent drawer journeys (moved mouse press in Chromium and WebKit; a click just inside a chip's edge in WebKit; in Chromium, a held touch, a drifting tap and a shift between release and the browser's tap; WebKit touch, Firefox and pen are not automated) |
| Claude Code engine status | Claude Code reports its own API retries (`engine.retry`), the subscription usage limit (`provider.limit`) and its warnings (`engine.notice`, CLI 2.1.283 and later). None is a failure or a Cairn wait. The conversation shows the latest retry as a neutral notice (web “Claude Code is retrying the request · attempt N/M” with reason, HTTP status and delay; Android « Claude Code relance la requête · tentative N/M ») until the agent's reply streams, a tool (a subagent among them) starts or the turn completes, when the run log marks it recovered (web “Recovered”, Android « Rétablie »); a retry Claude Code gave up on, or whose execution is stopped, interrupted, failed by the runner or replaced by a new attempt, leaves the conversation without being marked recovered; a limit warning, a limit covered by extra usage, or a limit that stops requests shows its window and reset time in the reader's time until the limit no longer applies, its reset time passes, or its execution ends or fails (a new attempt, perhaps on another account, reports its own); a limit that stops the turn fails it with `usage_limit_reached` and its reset, which the usage banner shows when the provider's wording gives none; warning and suggestion notices, and notices that stop the turn, show in the conversation, others only in the run log. A resumed Claude subagent keeps its row, steps and identity, reads “resumed” / « relancé », and shows its new report; resumed by a later execution, it shows as a new row of that execution, marked resumed. Public MCP and `cairn_installation` return the same events through `get_run`. These events exist only for Claude Code; Codex and OpenCode keep their own reconnect notices. | Web `engine-status.test.ts`, `subagents.test.ts`; Android `EngineStatusTest`, `SubagentsTest`, `EngineStatusViewsTest` / `EngineStatusDeviceTest`; backend `claude.rs` engine/limit/resumed-subagent fixtures, worker persistence and MCP `get_run` tests |
| Agent plan | The plan Codex, Claude Code and OpenCode keep while they work (one `todo_list` item whatever its source) shows as a card where the agent first wrote it, kept current and folded once finished; each later change leaves a line naming the steps finished, started, added or dropped; while the agent follows the current request's plan, a bar above the composer shows its progress and the step in progress, and opens the whole plan with its explanation | `AgentPlanTest` mirrors `agent-plan.test.ts`; `PlanViewsTest`; browser plan journeys in `chats-waits-and-teams.spec.ts` |
| Completion | Completion is implicit: no outcome below a completed reply (ADR-0099); a blocked report shows its reason below the final reply with expandable evidence and attribution; routine session rows hidden in chat; failures remain visible | Presentation/activity cases; device evidence expansion |
| Creation retries | Agents and local projects retain the acquired ID before any refresh step. Agent and project creation forms keep one UUID and the original POST payload across an uncertain response; retries recover the created record before applying edited fields with PUT. Save, uncertain-creation, latest-changes, token and reload failures have distinct feedback (English on web, French on Android), agents included: a replayed agent creation whose follow-up update fails reads « Agent enregistré, mais les dernières modifications n’ont pas été enregistrées. Réessayez. » with the server's detail, and a failed workspace reload after an agent save reads « Agent enregistré, mais le rechargement a échoué. Réessayez. » (saving again only reloads) instead of being swallowed; an edit rejected on a resource opened for editing reads as a plain save failure. A failed save brings its message into view. Web scrolls the alert above the sticky actions. The native Material editor clears field focus on Save and returns to the message at the top after a failure, even when a retry repeats the same message. A plugin project import retains the selected item and stores the returned project before refresh. | Shared `ResourceSaveCases` (projects) and `AgentPageCases` (agents created on their page) on JVM/device; browser creation retry journeys; backend creation replay tests |
| Automatic retry | Conversation and run detail count down the shared `Run.retry.nextAttemptAt` locally each second, rounding up and showing “Retrying now” at expiry. Antigravity model capacity and rate limits use the same bounded retry flow with the provider delay when available. Confirmed quota resets and Antigravity request refusals have distinct recovery notices in both clients. | `ConversationPresentationTest`, `RetryNoticeCases` JVM/device, web `run-retry.test.ts` and retry browser journey |
| Conversation failures | Both clients show one failure notice per failure with the provider's reason. A repeated reason (also when the final failed status gives it again) adds no notice, nor does the adapter's generic “Conversation interrupted.” after a turn failure (after a mere error report it shows that the turn ended), and an adapter's report of a stop Cairn requested (“Conversation stopped.”, “Claude execution stopped.”, “OpenCode execution stopped.”) leaves only the cancelled or interrupted status; a final status with a reason not shown yet (a time limit, a stopped process) shows it as its detail. When Cairn schedules an automatic retry, the failure notice stops reading as an error (web's warning style, Android's neutral notice) and is titled “Temporary error — automatic retry N/M” on web and « Erreur temporaire — nouvelle tentative automatique N/M » on Android; the next attempt's notice with the same reason replaces it, ending as “The agent ran into an error after N automatic retries” / « L’agent a rencontré une erreur après N nouvelles tentatives automatiques ». If the run ends or is stopped during the wait, the notice reads as the failure again. An agent reply that only repeats the failure (Claude Code's API errors) folds into it. The countdown stays in the waiting notice, and the failed-run banner above the composer hides once its reason shows as a notice. A turn's reconnect attempts, with or without the provider's retry flag, share one connection notice showing the latest, which the failure ending the turn replaces; a connection notice hidden after work continued does not stand for later failures. Run diagnostics keep the final status, without repeating a reason already reported. | Web `activity.test.ts` and chat browser journeys; Android `TimelineTest`, `ConversationPresentationTest`, `RetryNoticeCases` JVM/device |
| Runs | Conversation/result/files, history, fullscreen, stop/retry/resume, errors/account waiting, usage, snapshots, project source revision, workspace cleanup guard | Workspace journey; history/scroll regressions |
| Agents | Every permission is set on the agent's page (web `/agents/:id`, Android full-screen destination `agents/{id}`, also used for creation): overview grouped Accès / Exécution / Droits élevés / Profil with effective summaries, state chips and « N points à vérifier »; pushed sections for projects, skills (name + scope label), MCP connections and tools, Secrets & plugins (GitHub accounts are plugin instances there), nodes, execution mode, special powers, identity, engine and advanced. « Tous, y compris futurs » / « Choisir » lists with search from 8 items (choosing starts with no project, skill, MCP connection or tool selected, and with every current node), filters, counts and « Retirer » for missing targets. One draft with the « N modifications non enregistrées · Annuler · Enregistrer » bar, Back confirmation, review dialog (`POST /agents/{id}/preview`) listing the same additions (exclusive reservation, installation management, plugin/1Password grant) and reductions (projects, skills, MCP connections or « Tous » turned into a choice, MCP tools restricted, stricter execution mode, node execution, exclusive reservation, plugin/1Password grant, installation management) as the web, interrupted work and delegation reapproval (preselected only for delegations this save suspends; one `alreadySuspended` by an earlier change stays unchecked with « Déjà suspendu par une modification précédente. Ne le réapprouvez qu’après avoir vérifié ses accès actuels. »), inline errors, 409 « Recharger » rebasing the draft on the newest version (settings left untouched take the newer value, including the time limit field; selections — projects, skills, MCP connections and tools per connection, nodes, exclusive reservations, plugin grants — merge entry by entry: the newer entries without those removed in the draft, plus those added, a switch between « Tous » and a choice keeping whichever side made it; tool choices of deleted connections are dropped; machines and plugin instances are fetched again; an edited limit is kept). A new agent starts restricted: no projects, skills, MCP connections or tools, the current runner only, no installation management, exclusivity or plugins; sandbox YOLO (server defaults for existing agents are unchanged). GitHub accounts are ordinary plugin instances granted in « Secrets & plugins »; multiple instances may have full or selected access, with at most one explicitly chosen run-credential supplier per package. Removing the supplier does not choose a replacement. MCP tool choices of connections no longer granted stay in the draft (granting the connection again restores its restriction) and are left out of the save body (all kept with « Toutes »). While the machine list is loading or failed, node, exclusivity and powers summaries read « Non chargé » and node controls stay disabled. A missing skill is reported once skills have loaded, even when none exist. Work the preview reports as stopped is reviewed even without a listed reduction (« Accès modifié. … »); MCP tools chosen on a connection granted in the same edit are not a restriction. Both clients require `POST /agents/{id}/preview`; a failed or unavailable preview leaves edits unsaved and reports the error. The MCP section always offers « Toutes, y compris futures » / « Choisir », even before any connection exists (the empty state shows under « Choisir »); unticking a connection keeps its tool choices in the draft, and tool choices of deleted connections are never sent (the connection list is read again on « Recharger »). After a failed re-read on « Recharger », « Secrets & plugins » becomes unknown/read-only rather than showing the earlier state. A switch of execution backend on either side of a « Recharger » keeps that side's node lists whole (the owner's first); native → VM is listed as removing « exécution native ». Agent cards show « Exécution native » and « Exclusivité » only where it takes effect (omitted while machines are unknown, as in the Android agent list). Platform difference: the web agent list names plugin packages for owners, the Android list shows a plugin count (package names on Android only where the catalog is loaded). Dismissing the configuration of a newly enrolled native node cancels the « Qui peut utiliser » step; only a saved configuration continues to it. Platform difference: the unsaved-changes count is one per changed setting on Android, one per changed entry on the web. If the machine list fails to load, node access (including « Exécution native sur l’hôte ») is read-only with « Réessayer », the held run permissions and exclusive reservations are listed by id, and access is never restricted from an empty list; run permissions on nodes that are gone, revoked or of the other execution backend are listed as removable « Introuvable » / « Indisponible » rows and raised in « points à vérifier »; a native agent without a node cannot be saved (« Choisissez au moins une node native : l’exécution native ne s’applique jamais à toutes les nodes. »); likewise, if the plugin catalog fails to load, « Secrets & plugins » is read-only with « Réessayer », the held instance ids are listed, grants are kept as they are and none is reported missing. « Points à vérifier » list a selected project that no longer exists, a missing skill, a disabled MCP connection the agent holds (one by one or through « Toutes »), inactive exclusive reservations, missing, unavailable or disabled plugin instances and suspended delegations. The review opens for a power or secret added, work the preview says stops, a delegation this save suspends; a delegation already suspended by an earlier change does not open it alone. Reordered MCP tool choices are not a change. A created agent's recovery update sends the revision returned by its creation, so a concurrent change shows the conflict instead of being overwritten. Agent cards show a short access summary | `AgentEditingTest` (draft, summaries, review, rebase including the time limit, new-agent draft, omitted empty grants, unavailable held grants); shared `AgentPageCases` on Robolectric (`AgentPageTest`) and device (`AgentPageDeviceTest`); `InstallationAccessCases` |
| Gmail and GitHub webhook setup | Both apps use the same connection setup fields and dashboard blocks. Gmail shows the Pub/Sub URL and watch status. GitHub lists repositories, their verification status and the URL and signing secret action for the signed-in installation owner. Agent and public MCP requests can read status and refresh it through plugin management. | Beacon `provider_webhooks` relay integration and the shared native plugin panel renderers |
| Agent plugin grant recovery | Web and Android list tool, command and hook contributions for explicit per-instance grants; this configures access to a hook contribution, not the no-code editor that authors hooks. During a 409 reload the grant editor is disabled. Saved resource roots whose types are no longer declared by a contribution are shown as stale and fail closed; owners can remove them, with the final root removal clearly making the contribution unrestricted. | Browser `contribution grants use resource ancestry, review, conflicts and explicit credential suppliers`; Android `AgentPageCases.removedResourceTypeIsShownAsStaleUntilItsRestrictionIsRemoved` and `AgentPageCases.pluginGrantEditorIsDisabledWhileConflictReloadReadsGrants` on Robolectric/device |
| Plugin grant review context | Before saving plugin grants, both apps review which plugin access changes and what those grants allow. A new agent starts without plugin access until its owner selects contributions. Full instance revocation uses the reduction warning on both clients and still requires confirmation. Instructions appear as a grant only when Rust `str::trim` would retain text; web and Android use Rust's Unicode whitespace set, including U+0085 and excluding U+001C–U+001F. These screens configure plugin rights only; no-code hook rules are configured separately. | Web plugin-grants unit tests, Android `PluginGrantsTest`, backend `agent_grants`, browser `contribution grants use resource ancestry, review, conflicts and explicit credential suppliers`, Android `AgentPageCases` on Robolectric/device |
| Typed agent contracts (#403) | Both editors use generated profile/settings/permissions, complete revision-checked create/replace and read-only preview commands, creation retry identities, and generated avatar configuration/generation/upload calls. No visual redesign. Explicit nulls preserve all-resource selections; unknown providers fail decoding. Unsaved profiles never request a portrait. Native owner confirmations stay in the review command; agents cannot broaden their own grants. | Shared agent wire corpus (Rust/TS/Kotlin), `AgentEditingTest`, `AgentPageCases` JVM/device, web agent access/avatar journeys, both MCP interfaces |
| Main agent | Projects, skills and MCP are shown as locked « 🔒 Fixé » rows with the explanation banner; nodes, exclusive reservations, 1Password/plugins, installation management, execution mode, model and advanced settings stay editable. Android no longer offers restrictions the server rejects | `AgentPageCases.mainAgentShowsFixedAccessAndKeepsItsEditableGrants` |
| Nodes and exclusive reservations | Every node supports the same exclusive grants and reservation display/release on web and Android. Native and automatic agents can hold native grants; execution-backend mismatches remain refused. Public MCP and `cairn_installation` share the same profile grants and capability projection, with owner-only grant changes. Native CPU suspension affects managed cgroups; external host applications and GPU allocations continue, and administrator enforcement is cooperative. Execution and « Réserver en exclusivité » are granted per node on the agent page (`access.nodes`, and the live grant `exclusiveNodes` at the agent's top level, outside `access`); exclusivity needs execution, and turning execution off removes it. Node cards list who can run there and who can reserve it, read-only, with « Gérer l’accès depuis les agents ›»; « Configurer » no longer edits or sends `exclusiveAgents`. After enrolling a machine, a single last step « Qui peut utiliser « X » ? » (« Plus tard » / « Terminer ») calls `PUT /nodes/{id}/agents` with `{ agentIds, add: true }`: only the newly chosen agents are sent and granted, never revoking anyone; agents already allowed on that machine are shown checked and locked (« Déjà autorisé sur cette machine »), and agents allowed on every node are not sent. Nothing is sent when no agent is newly chosen. New agents default to Firecracker. The « Qui peut utiliser » step lists agents of another backend disabled with the reason (the server refuses them); a newly enrolled native node is configured first (native execution, trusted people), then opens the same add-only step offering native agents. A node's « Passer en natif » / « Passer en VM » (web “Switch to native” / “Switch to VM”) action pre-fills the add-machine step with its name and the other backend (no backend choice), runs the usual configuration and agent steps for the new node, then offers « Retirer l’ancienne node VM/native ? » / “Retire the previous Firecracker VM/native process node?” (both nodes usually share the machine name, so the dialog says “previous”/“new” node): it lists agents granted the previous node by name, explains that pinned and preferred conversations return to automatic placement while conversations keep their backend, shows the previous runtime's uninstall command, and revokes with `releasePlacements`. The enrollment assigns the replacement identity before connection, so concurrent enrollments cannot advance this switch. The same setup and retirement controls are available through public Cairn MCP and `cairn_installation` (`list_nodes`, `list_native_callers`, `create_node_enrollment`, `update_node`, `update_node_storage`, `revoke_node`), with management scopes and revocable installation grants. Android uses French Material toggles on nodes; web uses a backend selector and checkbox rows. Firecracker remains the default. | Native policy/lease tests; native browser and Compose cases (`NodePlacementCases`, `AgentPageCases`, `AgentEditingTest`); device validation recorded in PR |
| Adding a machine without an address | Both clients create the enrollment without an address by default; the returned command (`…/install/node.sh` with the installation ID, backend and manager certificate pin) installs the node gateway, which Beacon introduces to the manager: no address, certificate or open port. Both explain that the machine connects directly when the networks allow it and that otherwise its traffic, conversation disks included, transits Cairn's servers encrypted end to end, and offer an optional direct manager address (web « Connect directly instead » disclosure, Android « Se connecter directement plutôt » button) sent as `managerUrl` only when filled. Uninstall commands also remove the gateway once no other Cairn runtime remains on the machine. Both native uninstall commands refuse removal while migrated XFS pool units remain installed and direct the operator to the native-node removal procedure. The public MCP and `cairn_installation` `create_node_enrollment` behave the same (`route: beacon` without `managerUrl`). | Beacon `node_channel` tests (real Beacon, installation and gateway); `nodes` enrollment tests; Chromium beacon installation journey; Android device validation pending |
| Projects | Remote branch or committed local snapshot, path and base branch, starting revision in run details | Contract decoding; form/API comparison |
| Skills and MCPs | Skill content/files, scopes and validation, MCP configuration/authentication/discovery/tool restrictions | Existing API and MCP/Compose cases; form/API comparison |
| Account/installation scope cleanup | Android centralizes streams, read markers, drafts, notification scope and session cleanup in a private ViewModel transition. Same account/installation/role/CSRF preserves cached history and files; changing any clears them. Beacon outages retain a restorable session. When the last access is removed, the « Aucune installation » page now hosts the snackbar, so the access-change and account notices appear there (web reports an inaccessible installation inline); web behavior is unchanged. | `ScopeTransitionTest`; shared `CairnAccountCases` HTTP 403 journey in JVM/device wrappers; `OlderPagesScopeTest` API/page cancellation; web `api-connection.test.ts` |
| Connections and access | OAuth, Codex and Claude Code accounts/usage, token grants, authorization, logout and encrypted sessions | Existing network/authorization/cache suite |
| Plugins | Instance and panel forms share defaults on opening, typed numbers, omitted blank text/numbers, explicit false/empty choices, exact choice identifiers (including admitted whitespace), hidden declared values and no secret prefilling. Text trimming and secret blankness on both clients follow existing Kotlin `Char.isWhitespace` (Java WhiteSpace/SpaceChar union): U+001C–U+001F are blank; U+0085 and U+FEFF remain meaningful. Instance secrets are trimmed; nonblank action secrets retain raw bytes. Shared boundary corpus checks the actual Kotlin/JDK runtime and both production helpers; server instance control rejection remains independent. Required selects use null/empty missingness, including whitespace-only option IDs, while required text still uses blankness. Unchanged returned forms retain drafts; changed form definitions reset their controls on both clients. Web centralizes these rules in `plugin-form-values.ts`; Android retains native controls and the existing `formValue`/`pluginSettings` contract, with a shared JSON scenario corpus (`PluginFormValuesTest`). Shared server admission rejects inconsistent manifest constraints/defaults (text cap 10,000; secret cap 16,384); package upload uses the web file selector and the Android native folder picker; both review the same validated manifest. A package with no usable version shows its stored version errors in review, and its page offers that review on both clients. Catalogue, instances, manifest-driven settings and secrets, read-only agent grants (set on agent pages), version/file review and approval, declarative panels/actions/tests, native Discord setup and delegation/access/activity, 1Password instances (a Permissions step with the owner-only « Create items and edit fields » switch; the agent page's 1Password note says writing needs that switch and nothing is deleted); JSON/TOML manifest review and package-owned program check/install/restore (native folder uploads on Android) | `PluginsJourneyTest`, shared `PluginsCases` / `PluginsDeviceTest`; browser plugin journeys |
| Typed plugin instances (A12) | Web and Android use generated instance/configuration, form and sign-in models and the same generated typed management command. Existing native presentation, OAuth account binding, shared setup, initial additive owner grants, people approval/removal, test/panel/action, pause/delete/disconnect and visible errors remain equivalent. Replacements carry the instance revision; agents keep the explicit grant/native-authority refusal. Public views omit credentials and internal authority. | Shared plugin Rust/TS/Kotlin corpus; plugin browser journeys; `PluginsCases` / `PluginsDeviceTest`; backend plugins, plugin_agents, Discord, Gmail, program installers and live-revocation scenarios |
| Typed plugin packages and preparation (A13) | Both apps consume the generated catalog, manifest, setup, package, program and operation contracts. Package upload selects files on web and a directory with Android’s system picker; cancellation is inert. Approval, activation and program check/install/restore retain asynchronous polling and the same owner checks. No visual redesign. | Shared package wire corpus (Rust/TS/Kotlin); `PluginPackagesTest`; `PluginsCases.packageUploadUsesTheNativeFolderPickerAndCancellationIsInert`; browser package/program journeys; backend cancellation, concurrency and live-revocation cases |
| Plugin device sign-in | A package whose credential declares `deviceFlow` (GitHub) offers sign-in in the instance editor beside the token field, which stays available: start, show the user code (copyable), open `verificationUriComplete` or `verificationUri`, poll every 2 s (404 = expired), cancel; the form handler and the save then send `credentialFlow`, never a token. Platform difference: Android shows the code in large monospace with a native copy button and opens the page in a Custom Tab; leaving the editor or pasting a token cancels an unfinished sign-in. | `PluginsCases` device sign-in cases on JVM/device; web plugin unit tests and plugin journey; backend `github_plugin` device-flow test |
| Plugin OAuth accounts | Manifest-declared authorization-code sign-in with PKCE, client settings/secrets, a copyable central Beacon callback URL shared by all installations, browser consent, polling, verified mailbox identity, reconnect and disconnect. OAuth instances hide the manual token/device-code fields. Several accounts have separate instance grants. Android uses Custom Tabs and native copy controls; the callback is completed by the authenticated web page. Public MCP and the opted-in installation tool provide the same account lifecycle without returning credentials. | Shared `PluginsCases.oauthAccountsUseTheSameEditorWithoutATokenOrDeviceCode`; Chromium/mobile WebKit `gmail-plugin` journeys; backend `gmail_plugin`, central multi-installation OAuth relay and installation MCP grant tests |
| Plugin setup assistant | Instance creation and editing follow the setup the installation resolves (`setup` on each catalog package and version). Each step shows « Étape N sur M », its title and description, the choice to reuse a shared step (« Réutiliser la configuration de … » with the short client ID in monospace, preselected for a new instance; « En configurer une nouvelle ») sending `sharedFrom` to the form, sign-in and save without the secret reaching the app, the checklist (ticks, link buttons that tick their task, the callback URL with a copy button), the warning, the step's fields with presets as radio cards (« Permissions personnalisées, réglées ci-dessous. » and an « Affiner » section open while no preset matches) and « Risque faible / moyen / élevé » pills on switches, the credential (token, or sign-in labelled with the step title, « Se reconnecter » when editing, « Se connecter avec un autre compte » once signed in; « Connecté. » or, on the last step, « Connecté. Enregistrez pour garder ce … »), the package's form view where the web shows it, the delegation (every agent can be chosen: « Accès large » / “Broad access” on agents that can manage the installation or open several projects, and for « Tout le monde » also write, use MCP connections or plugins, with a warning naming what the chosen agent lets these people do, including grants to the edited instance and draft grants on the agents step; an agent with one project answers in it, a broader one outside projects) and, for a new instance, the agents to grant (`agentIds` only when ticked; an agent holding another instance of a package with `files`/`git` run credentials is disabled with « Utilise … »; editing stays read-only with « Gérer sur les fiches agents › »). Name and « Active » come on the last step (every step when editing); `nameFrom` names a new instance after the verified value unless the owner typed a name. The footer says what the step still needs, with « Annuler »/« Retour », « Suivant » (editing) and « Continuer »/« Enregistrer »; steps after the first incomplete one can't be opened for a new instance. A package with no step gets one « Détails » step. The plugin page without instances shows the summary, effort pill, numbered steps (« Une fois » for shared ones) and « Commencer la configuration »; the catalogue shows the effort pill (« Se connecter », « Coller un jeton », « Votre propre app » in the warning tone) until the first instance exists. Platform differences: steps are a horizontal rail under the top bar and the actions a bottom bar; system Back goes to the previous step before closing; host-written step titles are shown in French (« Réglages », « Se connecter avec … », « Qui peut lui parler », « Détails ») while titles, checklists and presets written by a package stay in its language; the save button reads « Enregistrer » without the instance noun. | `PluginSetupTest` on the shared `tests/fixtures/plugin-setup.json` corpus (resolved steps, presets, sources); `PluginDelegationTest` and web `plugin-delegation` unit tests on the warning; shared `PluginsCases` (Gmail reuse/presets/sign-in/naming/grants, 1Password checklist and grants, GitHub-style one account per agent, Discord, OAuth and device sign-in through the steps) on JVM and device; web `plugin-setup` unit tests and browser plugin journeys; backend `gmail_plugin` shared-setup test |
| Plugin projects | Project creation offers the server folder or each plugin project source (`projectSources` of active packages with an enabled instance), then an instance when there are several, then a picker (`GET /plugins/{id}/projects`) with badges, default branch, update date, client-side search loading further pages, imported rows disabled, and `POST /projects/import`. Platform difference: Android picks the source and instance from native dropdowns. | `PluginProjectPickerTest`, `ResourceSaveCases`; web picker unit tests and project import journey; backend `github_plugin` import test |
| Plugin skill sources | Skill import offers Archive or a plugin skill source: source (and instance when there are several), the source's fields drawn with the plugin settings renderer, optional folder, candidate folders. Sources show label, folder, short version and a link when the plugin gives one; status lists the latest version, message and date; update sends `{ version, base }`. Platform difference: Android chooses the source from a dropdown, the web from segments. | `SkillBundlesTest`, `SkillWorkbenchCases`; web skill unit tests and skill journey; backend skills tests |
| Plugin waits | Both clients use the plugin’s waiting and result displays, with generic fallbacks. For GitHub, a validated repository and target also enable direct PR and Actions links. Android uses French interface text and the system link handler. | `ChatWaitTest`, `BackgroundWaitCases`, web wait tests and backend `wait_for` tests |
| Notices | Errors, waits and account requests beside the work share one notice: a quiet card whose tinted icon carries the tone (info, warning, danger), with the text in the regular text color rather than filled in red or yellow. Web's `UiNotice` backs `UiAlert` (danger, `role=alert`), activity notices and the conversation and run wait notices; Android's `Notice` backs `ErrorNotice`, the conversation wait notice and the run's failure and wait notices, clamping long text until tapped. | Web unit and browser journeys asserting the alerts' text and roles; Android suites asserting « Masquer l’erreur » and the wait reasons |
| Grouped waits | Active waits show a compact result count, pending work or a problem, and the deadline. Expand to see the `all` or `any` rule, the reason and ten conditions per page. Each row shows its status and any job details, delegated conversation or GitHub links. The first result for `any` is marked and unneeded rows dim. Paused and historical groups retain the mode chip and segmented meter. The list folds after resumption. | Web `chat-wait.test.ts`, `chat-wait-card.test.ts`, `ChatWaitTest`, `WaitGroupViewsTest`, `BackgroundWaitCases` and backend `wait_for::groups` |
| Time waits | The single `wait_for` tool supports durations and dates; both apps show timer countdowns and distinguish a completed time (`Scheduled time reached` / `Échéance atteinte`) from an external condition timeout. Historical `sleep` events remain readable. | `ChatWaitTest`, `BackgroundWaitCases`; web wait unit tests and scheduled-wait browser journeys |
| Artifacts | Authenticated previews, versions, groups, images/PDF/Markdown, save/share and deep links from replies | Chat journey; artifact and link gesture regressions |
| Reading | Wrapped long text/URLs, selectable native Markdown, history pagination, stable reading anchors during drag/streaming, jump to latest. Android measures and restores the initial position before exposing its lazy history, then positions followed snapshots during the same layout to avoid replaying older positions. Web keeps its existing scroll anchoring. | Markdown/history suite; `HistoryFollowCases` on JVM/device; `ScrollResumeTest` checks initial and cached openings frame by frame |
| Chat rendering work | Same transcript, links, tables, selection and event identity on both clients. Web retains unchanged Markdown DOM blocks and code highlighting; timestamps retain native locale/zone formatting and refresh their context on every reader render. Android retains its native lazy reader and Markdown block cache; connection recovery excludes message presentations, including large streamed answers. Neither client truncates or splits long paragraphs to obtain a timing gain. | `message-times.test.ts`, `highlight-cache.test.ts`, Chromium/WebKit `chat-rendering.spec.ts`; Android `TimelineTest` and opt-in `ChatRenderingBenchmarkDeviceTest`; `docs/CONVERSATION-OPENING.md` |
| Live catch-up | Following the latest output, a resume past a backlog longer than one page reopens on the recent window; older messages load on scroll. When the newest window reaches back to the saved cursor (a backlog of replaced text snapshots), the reader receives only what it lacks and keeps its history and position. Reading older messages keeps the complete replay and the reading position. Oversized timeline cards are fetched in checked chunks before the page or cursor is accepted on both platforms. Stored backlog pages and the opening page bypass the live coalescing delay | Backend recent-window, compacted-resume, cached-resume, reconnect, oversized-card and history/reset tests; web connection test; Android `LiveTest`, `LargeTimelineTest`, `LargeTimelineDeviceTest`, `ScrollResumeTest` and `RecentWindowResumeTest` |
| Opening a conversation | The previous conversation leaves at once. Every saved copy opens immediately and resumes the stream from its cursor (it still shows without a connection); one the Fil shows as outdated (another turn, work in progress or a later change) says « Updating… » / « Actualisation… » at once, a current one only when revalidating takes more than a second. A conversation never saved opens on an outline of a conversation until the stream's first snapshot, which shows in one piece. Android rechecks retained pager previews when selected, including previously visited pages. The header names the conversation from the Fil meanwhile. Android follows the conversation list on its own stream beside every conversation; a browser tab asks the conversation's stream to carry it (`list=1`), keeping one stream per tab within the account's stream capacity, and uses the list stream elsewhere | `chat-switch.spec.ts` (switch frames, slow and outdated opens); `SavedConversationTest`, `SavedConversationCases` on JVM/device and the existing Android cache/resume suites; `docs/CONVERSATION-OPENING.md` |
| History cache persistence | Both readers retain recent conversations and restore the reading position. Android uses one coalescing cache writer per reader so persistence does not delay later received snapshots, drains pending state on exit and rejects invalidated or superseded work. Saved conversations hold their own history only (no list, no duplicated run) and up to 60 fit; Android names saved run logs with a session prefix and web uses the `cairn-history-v5` database. Both clients discard earlier history and reading positions on upgrade and rebuild the cache when opened online. Android rejects previous snapshots on read. The web removes the old database on first use and when clearing the cache. After a rollback, the previous client can recreate its own cache. A saved conversation the Fil no longer lists says it is updating until its stream answers. The web keeps its saved list out of the conversation count. | `CacheRefreshCases` on JVM/device, `HistoryCacheWriterTest`, `HistoryCacheTest`; `docs/CONVERSATION-OPENING.md` |
| Connection loss | A lost connection is a quiet notice that leaves on its own. Android probes the selected installation, reloads after any current action finishes and cancels old recovery when switching installations. The web shares recovery probes separately for Beacon account calls and installation calls, and retries safe HTTP reads; failed writes get a short toast and are never replayed. Local file failures and genuine application errors keep an actionable notice. Web stream errors also clear on recovery. Connection and failed-action feedback stay visible in fixed areas of active dialogs on both platforms | Android shared `ConnectionLostCases` on JVM/device, API transport/local-I/O regression; web API recovery suite and settings browser journey |
| Appearance | Android-specific « Signal » palette since 0.32.0 (paper/ink with the Cairn blue accent, coral for attention), agent/project identity colours, light/dark/system themes, font scaling, touch-sized labelled actions | Native captures; large-text/keyboard device checks |

Validation results are recorded in `../VALIDATION.md`; entries above identify the
coverage used, not a claim that every production account/provider was exercised.

## Platform equivalents

- File browsing uses matching left/right chevrons on both clients (including web
  PDF pagination and attachment browsing). Web uses Lucide chevrons; Android uses
  its shared outline icons and keeps text buttons for PDF pages. Back-to-parent
  actions retain their back arrows. This is a presentation change to existing
  navigation; public MCP and `cairn_installation` capabilities are unchanged.

- Quota exhaustion appears once as an inline conversation card on both clients.
  The compact neutral surface uses a small amber marker, a short status and a
  prominent alternative-agent action; account management and technical details
  are secondary. Spending limits remain distinct in the title, and any announced
  reset remains visible. Both clients show the initial alternatives check and
  refresh choices every five seconds while quota blocks the conversation (one
  second during switching, two seconds after a failed read). A temporarily empty
  or failed options response no longer requires reopening the conversation.
  These are presentation and read-refresh changes: the existing
  `get_chat_coding_agent_options` and `switch_chat_coding_agent` public MCP and
  installation tools retain the same availability and authorization checks.
  It folds the current quota's assistant echo, failed-turn notice and failed-status
  notice, while the run activity retains its diagnostics. Recovered quota
  interruptions stay hidden in the chat after account rotation or manual resume.
  Later admission waits do not reuse a recovered turn’s error or announced reset.
  The card distinguishes
  spending from usage limits, keeps any announced reset time and zone without
  inventing a date, and offers account management to owners. An active account
  wait promises automatic recovery even while the follow-up queue is paused;
  an older failed execution offers manual resume. Available alternatives appear as
  “Continue with Codex / Claude Code / OpenCode” buttons. A switch stops the previous
  execution and resumes the same pending message with bounded conversation history
  and preserved files; a pending switch survives a manager restart and can be stopped.
  Android uses native Material
  controls and French copy; web uses its existing English copy and a native HTML
  disclosure for technical details.
  Coverage: `chat-quota.test.ts`, the Claude spend-limit browser journey,
  `ConversationPresentationTest`, and shared `BackgroundWaitCases` on JVM/device.

- Navigation uses Android system Back, bottom sheets and a navigation rail on wide
  windows. Chat and run readers hide the global phone navigation to maximize room.
- The agent page is a list of sections that each open as a pushed screen on every window
  size, where the wide web layout shows a left navigation next to the content. System Back
  closes a section, then asks before discarding unsaved changes (web: route guard and
  `beforeunload`).
- On wide web screens, Settings switches the single sidebar into Settings mode with a left section list (`Workspace`, `Installation`, `You`, `Sensitive zone`) and uses Integrations tabs across Connections, Plugins and MCPs. Android keeps its grouped Réglages screen (`Espace de travail`, `Activité`, `Installation et compte`) selected from the dock or rail, with each destination pushed as its own screen.
- The web shell offers **Skip to main content** and moves focus into the page
  when the sidebar's Rules, Runs or New conversation link is activated by keyboard.
  Keyboard entry to Integrations starts at the active tab, and **Back to settings**
  returns keyboard focus to the Integrations link.
- Web moves focus to the corresponding control when switching between the sidebar
  and phone layouts. Cancelling a search command that would discard a draft returns
  focus to the editor. Closing the Fil filter or losing a focused Fil header action
  returns focus to the filter button. Web includes the requester's name in the
  accessible description of nested Fil rows. The compact MCP Overview follows its
  visual order when tabbing. Android uses its native navigation and accessibility focus.
- A subagent's activity opens in a bottom sheet on every window size, where the wide web
  layout shows a side panel. A team row opens that sheet directly instead of expanding inline.
- The plan bar opens the whole plan in a bottom sheet, where the web shows it in a popover
  above the bar.
- Android document/photo pickers and system share/save/selection replace browser
  upload/download/clipboard controls. External OAuth uses Custom Tabs.
- Attachments: the attach sheet lists recent photos from the device (asked for only when the
  user taps the tile; Android 14 limited access is supported), which browsers cannot offer; the
  web menu has Photos, Camera and Files. File actions use a long press on Android and a ⋯ menu
  on the web. Message images keep a fixed mosaic size on Android so the history does not move
  while pictures load. A single image on the web keeps its proportions; the installation records
  each new image's displayed size at upload, so the web reserves that box before it loads (older
  uploads without a size still size themselves when they load). Both viewers zoom images: pinch and pan on Android; an
  actual-size toggle with scrolling on the web. Web sharing prepares the original
  while the menu or viewer is open, then enables Share for a fresh user gesture.
  Both apps fetch original attachments through the authenticated binary stream
  route, including files up to the 10 MiB attachment limit when using Beacon.
  Thumbnail formats follow platform decoders: SVGs have a placeholder on Android
  and open in its full-screen viewer; browsers may show placeholders for HEIC.
- Installing a plugin package uses the native system folder picker on Android
  and file selection on web. Reviewing files and versions, approving packages,
  the instance setup assistant and configuring Discord are native on Android.
- Foreground updates use SSE. Background question and execution notifications use
  account-level native push through Firebase on Android and Web Push in the browser.
  Android rechecks the account and installation access before displaying a push.
- Drafts survive in-app conversation switching; sensitive attachments remain in
  app storage and are cleared with session logout/forget. No draft is uploaded
  before the user sends it.

## Test data and privacy

Device UI captures use a local MockWebServer fixture, synthetic messages and
example.test links. They do not contain production conversations or credentials.


### Immediate wait results (#255)

Web and Android read `chat.wait_ready.payload.immediate` and the reason recorded
with the result. Text is presentation only; historical text markers and observations
encoded in text are no longer interpreted. Both replay the structured wait cases
in `tests/fixtures/activity-events.json` with the existing native presentation.

### Older history pages (#263)

Both clients reject pages from a replaced history or stream epoch, keep accepted
pages through subsequent emissions/reconnects, and persist the combined displayed
snapshot. Android extracts these rules into the pure `OlderPages` class while the
web keeps them in `useLiveRun`.
Android also cancels a page request when its path/API Compose scope is disposed;
the web guards application with its connection generation. The lifecycle stream
resume adapters remain in place. `OlderPagesTest`, the `LiveTest` reconnect probe
and `OlderPagesScopeTest` cover the Android rules and scope/cache interactions.

The two clients fetch older pages at different moments. Android keeps its
three-screen buffer from the start: its lazy list composes only the rows on screen,
so a page arriving above costs little. The web renders the whole history, so it
fetches what the view shows when a conversation opens (more only while the history
is too short to scroll) and keeps the same three-screen buffer once the reader
scrolls up. Its « Loading history… » banner then appears only for a reader waiting
at the start. Both keep the reader's text in place as a page arrives: Compose by
row key, the browser by scroll anchoring, with the previous manual offset at the
very top (where browsers do not anchor) and in engines without anchoring.

The paging status matches the web's `role="status"` banner on small screens: like
its 90% width, the Android pill keeps a 12 dp margin from the screen edges, wraps
the error beside a whole « Réessayer » label, and becomes a rounded rectangle when
large text wraps. It is a polite live region for accessibility services. At
normal text size the pills keep their single-line capsule look and heights.
`pagingErrorFitsANarrowScreenWithLargeText` checks a 320 dp width at 150% text.

Native Linux conversations keep local directories. VM conversations keep local ext4 images. Both apps show storage pressure and allow same-node resume.

VM nodes no longer expose a FUSE capability or diagnostic. Web removes its stale
FUSE message; Android already has no FUSE field or message. Both use the existing
execution-readiness, KVM and storage diagnostics, and the same node capability
payload is returned by public MCP and `cairn_installation`. Both apps show the
supervisor update instruction alongside any remaining privilege or budget warning.

## Refactor campaign: current clients and protocols (2026-10-25)

Web and Android consume structured event payloads and installation-resolved plugin
setup. They no longer interpret payload-less tool/message events, JSON stored in
event text, historical wait markers, resource-based agent grants or old API save
forms. Agent previews and current grant APIs are required. Removed Android polling
workers and old web cache cleanup have no replacement migration. The relay accepts
only version 5; direct authorization accepts only version 4 and DataChannel
envelopes only version 1. The installation sends an `update_required` control frame
before closing a peer with an incompatible envelope or channel label. Both clients
stop ordinary requests and live streams on a protocol mismatch and display an
update-required message in the workspace.
Android also presents Beacon’s `updateRequired` installation status, as the web does.
Update the app, Beacon and installation together.
Network fallback from direct transport to the relay remains available. Current
activity and plugin presentation is unchanged; there is no platform difference or
new UI/MCP/installation-tool capability.

### MCP typed contracts (#415)

Web and Android use the generated MCP settings, view and nine operation clients.
Both replace complete settings with the current revision, preserve omitted secret
changes, select tools, test, disconnect, delete and cancel pending OAuth at the
server. Web redirects in its authenticated browser session; Android opens a Custom
Tab, then polls the session-bound native callback. Android cancellation now calls
the same server cancellation operation instead of only stopping its local poll.
If the user has left the initiating view, a late sign-in response leaves the
current view in place. Android can finish the handoff after rotation on the same
navigation entry.
Public MCP and `cairn_installation` share the registry and policy. Begin returns a
human management URL for agents; status never consumes another session's callback.
PKCE, refresh and private-network/metadata protection remain in the existing
protocol implementations. The shared corpus qualifies Rust/TS/Kotlin; browser MCP
journeys and `McpJourneyCases` (JVM/device) cover the clients.
Both apps can start explicit OAuth when MCP discovery is public and only some
tools require authorization. Both forms can use verified OAuth metadata while
anonymous legacy initialization is pending. Test connection can still read the
anonymous catalog for a connection configured with no authentication.


A15 account contracts: Connections on web and Android use generated Rust account,
usage, sign-in and command models. Renaming, pause and parallel limits send complete
settings with the current revision, and a stale save reports its conflict before
reload. Native sheets, usage windows, device-code/browser steps and OpenCode order
are preserved. Both tools expose the same registry with account policies; agents
never obtain human sign-in challenges or credential-management authority from an
installation grant. Existing AccountsJourneyTest / AccountsDeviceTest and browser
accounts/OpenCode/Claude journeys qualify the corresponding native presentations.

Manual account refresh retains the authenticated owner policy on both apps: it can
refresh credentials and redeem a banked reset. Agent tools expose the same operation
with an explicit human-required refusal; automatic usage remains readable.

B2 (#417) : les 11 opérations de comptes utilisent le registre commun et ses clients
générés, y compris les fournisseurs de clés, l'ordre et le refresh. Les catalogues
Codex/Claude/OpenCode remplacent les modèles manuels des deux apps par les contrats
Rust générés ; présentation et choix natifs conservés. Les capacités absentes d'un
fournisseur renvoient `unsupported`. Le MCP public et `cairn_installation` lisent les
mêmes catalogues et un suivi `accountId/provider/state/phase` d'une connexion déjà
lancée par le propriétaire, sans URL ni code. Connexion, remplacement de clé,
code, annulation, suppression et refresh manuel renvoient `humanRequired` aux
agents ; les apps gardent leur preuve de propriétaire. Aucun flux de confirmation
ponctuelle du propriétaire n'est ajouté.


A8 (#409) : questionnaires, réponses privées, attentes simples/groupées et lineage
utilisent les contrats Rust générés sur web et Android. Réponse et annulation de
gestion utilisent les clients générés ; annulation de gestion et retrait workspace
du run courant gardent leurs autorisations distinctes. Les champs secrets restent
absents des vues publiques après envoi. Les cartes d'attente et de délégation
gardent leur présentation native et leur rendu existant ; les adaptateurs de
présentation lisent les observations typées sans refonte de timeline.

Attachment quota reservations (D2): both apps retain the generated A7 attachment
model, binary upload endpoint, previews, retries and existing presentation. Limits
remain 10 MiB/file, 40 MiB/message, 200 MiB/conversation and eight files/message.
No platform difference or client error mapping changes; HTTP, both management
tools and plugin imports share the reservation writer.

Personal read state and installation settings (B4, #419): both apps mark Fil items
read and snooze conversations with the generated `markRead` and `snoozeChat` calls.
Read marks keep the finish of the work seen and each account keeps its own state.
Settings and the audit list use `getInstallationSettings` and
`listAudit`. Web keeps English copy and Android French Material controls; the web
audit list shows 20 actions while Android shows the 100 returned entries with their
details, as before. Personal state follows the account that authorized a public
grant; executions without an account delegation are refused and see no personal
state.

Local conversation disks (ADR-0083): both apps remove the owner's S3 configuration
and probe section. HTTP, public MCP and `cairn_installation` also remove
`get_storage_settings`, `save_storage_settings` and `check_storage`, including their
generated clients and schemas. The per-task storage limit and node disk reserve remain
available with their existing authorization. Both apps also remove the clean disk
cache budget, synchronization interval and lag threshold from node storage editors
and summaries. Installation runtime settings retain only disconnection and shutdown
deadlines; publication interval/cache and capacity-wait controls are removed.
`get_node_runtime_settings` and `save_node_runtime_settings` share the typed HTTP
contract and live authorization on public MCP and `cairn_installation`. No platform difference:
web retains the installation settings sections and Android the native settings
panels surrounding the removed section. Browser and native Compose settings
journeys cover the retained task limit and absence of S3 controls.

B3 preparations (project source pages/import, skill import/source status/update)
use the same bounded manager operations on web, Android and both tools. The apps
keep their existing busy states while generated calls poll the result; failures
retain their HTTP status, including revision conflicts. Tools receive an operation
id and use `get_plugin_operation`/`cancel_plugin_operation`. No layout change.

Plan requests retain their badge for attachment-only messages on both clients. Native Plan, approval, stale rejection and attachment-only journeys share cases between Robolectric and instrumentation; device qualification executes `PlanTurnDeviceTest`.

Both clients display historical Plan proposals that lack a request ID. A fresh
proposal is required for approval on Web, Android, HTTP, public MCP and
`cairn_installation`.

Large Plan proposals: both clients resolve bounded event references with checksum-bound content chunks before applying stream/history cursors. Full proposal text, reviewed identity and root/child attribution remain available; no shortened notice is used as an approvable plan.

Submission authority is captured from the originating draft before asynchronous preparation. Web cancels a not-yet-submitted send when navigation changes its conversation during creation/upload; Android already captures the Plan argument and original request at invocation. Neither platform borrows another conversation’s draft to decide ordinary versus Plan execution.

A10 (#411): conversation placement read/configuration, movement and exclusive
reservation release use the same Rust-generated models and clients in both apps.
Web keeps its existing chips/dialogs; Android keeps its native placement sheet and
node cards. Omitted movement tags retain existing conversation constraints. No new
visual flow or platform-specific capability is introduced. HTTP, public MCP and
`cairn_installation` share the placement capability registry and current scopes;
execution-scoped exclusivity still requires the owner's existing agent grant.

Confirmed node changes expire the working environment on web, Android, public
MCP, `cairn_installation` and the agent workspace. Each operation requires the
new `discardWorkingFiles: true` confirmation while an environment exists; backend
migration's existing `confirm: true` is separate. Web shows the English loss
warning in its Move, migration and both revoke dialogs; Android shows « Les fichiers
de travail de cette conversation seront perdus. L’historique, les pièces jointes et
les artefacts sont conservés. » and adds a native `Confirm` after selecting a move
destination. No write is sent on opening or cancelling a confirmation. Already
expired environments select their next backend/node without that loss warning.
Both expiration notices allow causes other than inactivity. Revocation expires
every environment on the node; releasing placement choices remains separate.
The first admission waits for capacity on the chosen node while authorized;
queued messages and waits preserve their continuation. Files and
engine sessions are never transferred across nodes. Platform difference: English
web dialogs and French Material sheets/confirmations. Validation: node/backend
migration HTTP/MCP tests, `nodes.spec.ts`, shared `NodePlacementCases` on JVM/device.

Execution allowances use the generated ExecutionResources model in both apps,
including native disk allowances of 0/116/120 MiB after reserves. Configured node
budgets keep their separate generated NodeResources model and 128 MiB minimum.

The generated exclusive-status object envelope is shared by Rust, TS and Kotlin;
run-scoped MCP status returns `reservations` in the existing order. This protocol
shape correction adds no app interaction or platform difference.

## A16 — deliverable metadata and skill provenance

Web and Android use the generated Rust `Deliverable` contract for conversation
and mission run files. Existing galleries, version selection, preview/download,
owner sharing/revocation and member copy of existing public links retain their
native presentation. Skill source contracts were already generated by B3; their
SQL conversion preserves the import/update/detach lifecycle and bundle files.
Public MCP and `cairn_installation` add `list_run_artifacts`, `read_run_artifact`
and `set_run_artifact_visibility` without a conversation ID or conversion. Reads
retain bounded chunks and checksums; execution grants remain revocable. No visual
redesign or Beacon account capability is added.

### Agent contribution grants (ADR-0075 D, #513)

Both agent pages edit per-instance full access (including future contributions) or
selected tools, commands, hooks, instructions, conditions, project/skill sources
and run credentials. Searchable resource pickers use the resource listing and
resolution APIs, show readable type hierarchies (« Servers › Channels ») and
resolved root paths (« Team › #support ») with pagination, and retain selected
roots across searches/types (« N/100 ressources racines sélectionnées »). Roots
cover descendants; other types remain unrestricted. Web embeds the picker; Android
uses a native scrollable Material dialog. Both explain immediate effects,
full-only shared setup reuse, project-bounded waits, and credentials voiding tool
resource restrictions.

No technical identifier is shown. A contribution reads as its manifest description
(trimmed), else its humanised name (`_`/`-` as spaces, first letter uppercased);
run credentials and instructions read « Identifiants de run » / « Instructions ».
A French kind tag replaces the raw kind (Outil, Commande, Événement, Condition,
Source de projets, Source de skills, Identifiants, Instructions). Resource types
read as their description, else their humanised name; an unresolved root falls
back to « type · id ». Stale warnings and the review use the same labels.
Platform note: Android labels project/skill sources by description, then title,
then humanised name.

The review lists one structured line per changed instance: « Package · Instance »,
a short « avant → après » (« Aucun accès », « Accès complet », « N contributions »)
and folded « Détails » with one bullet per granted contribution (« label (tag) :
toutes les ressources » or its resolved roots) plus the immediate-effect sentence.
Run credential supplier changes read « Identifiants de run » with « avant → après »
and the existing warning. The beneficiaries block (« Ces nouveaux droits
s’appliquent à : … ») stays at the top, above the scrolling changes, and the save
button is a filled primary button.

The credential supplier is explicit, at most one instance per package. Selecting
the credentials contribution selects its supplier; moving it removes the previous
selected credentials contribution but retains other contributions. Revoking it
never selects a replacement automatically. Both keep changes in the agent-page
draft, include them in sensitive review, and support discard, revision conflicts,
reload and retry after a profile save followed by a failed grant save. Profile
settings and contribution grants use their existing separate revision-checked
APIs; a successful profile save remains saved if the grant save fails.
An explicitly checked bot reapproval also sends the revision-checked profile
request when only grants changed; leaving it unchecked never reapproves it.
Warnings use all draft grant instance IDs, including selected contributions;
locally revoking access removes its warning without widening the full-only profile
compatibility list.
Tapping the active native access mode leaves contributions, resource roots and
the credential supplier intact, matching reselecting the current web option.
Conflict reload retains a resource restriction for every type still restricted
on both sides; removing different roots cannot silently free that type. Grant
equality ignores JSON field insertion order and selection ordering, so
undoing a local edit still accepts a concurrent reduction during reload. Resource
listings and ancestry resolutions share four client preparation slots across all
pickers, including selected-root labels. Temporary capacity failures retry with
bounded backoff. A failed path keeps resolved choices and selected roots visible;
unconfirmed choices stay disabled until the owner retries successfully.

Public MCP already reads/replaces these grants and lists/resolves resources;
`cairn_installation` retains read/reduce-only authority. Grant editing keeps its
existing authorization. Both sensitive reviews warn that anyone able to use the
agent can exercise its permissions through it, and name those people (#534). The no-code
hook rules editor is absent from this change; selecting a hook grant only controls
which events may be delivered. No account management capability is added. Coverage:
`plugin-grants.test.ts`, the agent-access and isolated agent-grants browser
journeys, and native `PluginGrantsTest` / shared agent-page JVM and device cases.

## Fil avatar activity badge

Android rotates the bottom-right progress glyph only while the agent is actually
working. Queued and exclusively suspended work stays still, and finished work has
no badge. The Compose animation follows the system animation scale. Web already
animates the working avatar's orbit (with its reduced-motion fallback). Status
labels and all action/tool interfaces are unchanged. Shared JVM/device
`FilAttentionCases.avatarLoaderAnimatesOnlyWhileWorking` compares rendered frames
and checks that queuing stops the animation and completion removes the badge.

## Installation opt-in for chat Plan mode

Web and Android installation settings let the owner enable or disable new Plan
requests. New and existing installations default to disabled until explicitly
enabled. Both composers follow the live installation policy. A restored Plan draft
stays blocked until Plan is enabled or the user explicitly turns its Plan choice
off; it is never silently sent as an ordinary request. Accepted queued requests,
active turns and their questionnaire answers retain their Plan boundary. The public
MCP and `cairn_installation` expose the same revision-guarded setting with read/manage
authorization. Web uses an English switch button; Android uses a native French switch.

### Scheduled wait placement with delayed engine events

Web and Android keep a scheduled wait after the final replies of its turn even
when the engine reports `turn.started` after wait registration. Streaming and
reloaded history use the same order; resolved waits remain before resumed replies.
The wait commands, cancellation and public MCP/agent tool contracts are unchanged.
`chat-wait.test.ts`, `ChatWaitTest`, the scheduled-wait browser journeys and
`BackgroundWaitCases` cover this ordering on both platforms.

### Local conversation disk reporting (ADR-0083)

Web and Android show local disk usage. Neither app shows S3 publication
age/errors, overdue remote sync, or space reclaimable by evicting an inactive
environment. The node and run responses used by public MCP and
`cairn_installation` expose the same local accounting and omit the obsolete
backup view. Android
uses native French labels; web uses its execution panel and node capacity details.
Both apps describe the native filesystem prerequisite. Public MCP and `cairn_installation` expose the same node capability payload.

Node storage settings hold only the free disk reserve in both apps, public MCP and
`cairn_installation`; the shared memory cache field is gone from editors and
summaries. The execution node panel names only the states nodes report: waiting
for a compatible node, updating the node, a full disk and a paused storage check
(`storage-observation`). Old disk cleanup describes disks of deleted
conversations or of conversations now running on another machine. Android
localizes only the node alert kind the manager raises (`waiting`); web shows the
manager's text.

## Expiring conversation links

Owners can create, inspect, replace and revoke an unlisted live conversation link from
conversation options on web and Android. Expiration is selectable from 1 to 720 hours,
24 hours by default. Android uses the native share sheet; web copies the link.
Recipients need no account. The public read-only page includes messages and every
published artifact version, and disables indexing and caching. Expiration, revocation
and conversation deletion deny both history and files. The same management operations
are available through public MCP and cairn_installation with management authority.

Rule budget alerts (ADR-0075 F): web and Android display an installation-level
alert only for its creator. Android rechecks the active account and current rule
state before displaying it. Both open the installation inbox; ticket I supplies
the rules detail and editor navigation. No conversation is fabricated for alerts.

Rule engine limits (ADR-0075 F): the Rust-generated web and Android catalog models
share the 1,000-item and 16 MiB event-data limits across unresolved admissions and
active triggerings. The server grants one action at a time per rule and shares
executor slots between rules after each action. There is no platform difference.

Rule editor recovery on Android retains at most 32 encrypted snapshots of up to 4 MiB each for seven days, swept on store creation and editor scope changes. Snapshot keys and authenticated encryption bind the account, installation and editor session. A failed load after Android recreation leaves the restored draft visible for copying, with a retry before saving. Web recovery uses the current editor session draft.

## Background job waits

Web and Android identify a `job_finished` wait as background work and show its
exit status, elapsed duration and bounded log tail. Both use the same durable
wait observation and retain pause/stop behavior. No platform-only control is
introduced.

When a wait's result arrives while the turn that scheduled it never ends, both
cards follow the conversation's `waitResume`: "Ready to resume · waiting for the
current turn to end" / « Prêt à reprendre · fin du tour en cours attendue », then,
after 10 minutes without progress (60 after the engine announced background tasks),
"The previous turn is blocking the resume" /
« Le tour précédent bloque la reprise » with an explicit "Stop it and resume" /
« L’arrêter et reprendre » action calling `resumeChatWait`. The header reads
"Wait blocked" / « Attente bloquée ». Both apps show the state to readers and offer
the action to people who can direct the conversation's agent. Both keep lost
environments and recorded wait results visible while paused. An accepted resume
stays visible while the queue is paused and continues when the queue resumes.
Follow-ups stay in the editable queue while the prior turn is stopping or the
wait's environment was retired.
Both cards retain the original deadline result and show an authorized job
receipt recorded afterwards on the retired wait.
They keep the Stop-and-resume controls visible when Cairn records a ready
observation while the previous turn still runs.
Both histories use the wakeup ID to keep the result and the resumed wait in one
card when the result changes or the original wait event is outside the page.
Both move dialogs
explain that a pending wait from an unfinished turn stays in the conversation.
Public MCP and `cairn_installation` expose
the same `resume_chat_wait` operation. No platform difference.

## Product analytics (PostHog)

Web and Android send explicit PostHog usage events through Beacon's first-party proxy
(`/api/account/analytics/posthog/...`) when `CAIRN_BEACON_POSTHOG_KEY` is configured on
Beacon; self-hosted installations never contact PostHog directly. Both apps identify
signed-in users by Cairn account ID and email, emit matching `snake_case` event names and
closed screen names without conversation content, prompts, titles, raw URLs or secrets, and
reset identity on sign-out. Both apps provide a device-level opt-out toggle next to
performance diagnostics (`cairn_analytics` cookie/localStorage on web, DataStore preference
and `X-Cairn-Analytics-Opt-Out` header on Android), which Beacon also honors on server-side
events. This preference is UI-only and excluded from public MCP and `cairn_installation`.
Web uses the bundled `posthog-js/no-external` SDK (no external scripts, no autocapture, no
session replay, `localStorage` persistence); Android batches events directly over OkHttp
using PostHog's `/batch/` wire protocol.

Both clients correlate acknowledged composer sends with the matching execution in
a synchronized conversation. `conversation_first_response_received` records
`latency_ms` from the server's user message send time to the first nonempty,
non-echo agent card's creation time, including queueing. `conversation_run_finished`
records the first terminal status observed for that message (`succeeded`, `failed`,
`cancelled` or `interrupted`) and whether a reply was observed. Both include
`coding_agent`. Divide successes by observed terminal events for the share that
succeeded. This measures client-observed turns. Background tasks, steering that
does not start a turn, and completions missed while away may be absent.
Correlation uses at most 128 pending message IDs in memory and clears on
sign-out, account change or analytics opt-out. Reopening history alone sends nothing.

On route changes both apps report the previous route, connection loss and
installation availability. Web also reports document visibility. Web bounds
recovery and availability probes at ten seconds and tolerates one failed Beacon
poll. An explicit offline reply takes effect immediately. Android retains its
native OkHttp deadlines. JVM tests use explicit fixtures even for APKs configured
with a distribution Beacon origin.
