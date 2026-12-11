# Slugs lisibles pour les installations et les conversations

Date : 2026-10-12.

Les nouvelles URLs de l’interface utilisent un slug enregistré, par exemple
`/installations/quiet-cedar-1234abcd/chats/bright-otter-5678abcd`. Un slug généré associe
un adjectif, un nom et huit caractères hexadécimaux aléatoires. Une contrainte
unique et une nouvelle génération en cas de collision garantissent son unicité :
globale pour les installations, locale à chaque installation pour les conversations.
Renommer un élément ne change pas son slug. Les nouvelles conversations reçoivent
leur slug à la création ; aucun rattrapage des anciens enregistrements de
conversations n’est effectué.

Les UUID restent les identifiants des données et des autorisations. Beacon résout
le slug d’une installation dans les seules installations accessibles au compte,
puis utilise son UUID pour le relais et la connexion directe. Les anciens liens
d’installation redirigent vers le slug en conservant le chemin, la requête et
le fragment. L’installation résout les slugs des conversations via un index ;
les accès par UUID restent acceptés. Les brouillons et la sélection d’une
conversation restent associés au UUID. Seul le slug d’installation peut être modifié, selon les règles ci-dessous. Connaître un slug ne donne aucun accès supplémentaire.

Les slugs des conversations restent conservés dans l’installation, conformément
à l’ADR-0028. Beacon ne reçoit aucun nouvel historique de conversation.

## Choix de l’adresse par le propriétaire (2026-12-11)

Lorsque les sous-domaines sont activés, le propriétaire peut remplacer le slug
d’installation dans les réglages web ou Android. Cette décision modifie la règle
initiale d’immuabilité. Beacon vérifie la session du propriétaire, l’origine
exacte et le jeton CSRF comme pour le nom affiché. Une autorisation MCP ou un
accès d’agent à l’installation ne confère pas cette autorité de compte.

Le slug est un seul label DNS ASCII de 1 à 63 caractères, en minuscules, avec
chiffres et tirets internes autorisés. Beacon refuse le préfixe Punycode, les
UUID ambigus avec les anciens chemins et les noms réservés au service.
Les slugs générés, choisis et abandonnés occupent le même registre global.
Chaque ancien slug renvoie directement au slug courant, même après plusieurs
changements. La redirection HTTP temporaire conserve chemin et requête et laisse
le navigateur reporter le fragment. Seules les navigations en lecture sont
redirigées. Une API ne rejoue jamais une écriture sur un autre hôte.

À compter de la migration, un nom n’est jamais remis en circulation. Les noms
supprimés auparavant sont inconnus. Le format historique reste donc réservé à
la génération aléatoire et au rétablissement des adresses enregistrées. Tant que le rattachement reste
ininterrompu, le propriétaire peut rétablir une ancienne adresse. Au détachement,
à la suppression du compte ou à la révocation définitive, toutes ces adresses
cessent de répondre et restent réservées, sans référence au compte. Toute
nouvelle revendication reçoit un nouveau slug. Le coût du registre permanent
évite de livrer des favoris, des liens partagés ou le stockage navigateur
d’une ancienne origine au prochain titulaire d’un nom.

Le changement n’exporte pas les brouillons locaux entre deux sous-domaines.
Les transférer ouvrirait le canal limité à l’origine canonique décrit ci-dessous.
Les deux interfaces préviennent le propriétaire avant le changement.

## Sous-domaines

Avec `CAIRN_BEACON_INSTALLATION_SUBDOMAINS=true`, l’interface utilise
`https://{slug}.cairn.build/chats/{conversation-slug}`. Chaque hôte sert la même
application Beacon ; les machines des installations restent derrière le relais
et la connexion directe décrits par l’ADR-0033. Le mode est désactivé par défaut
jusqu’à la préparation du DNS et du certificat wildcard.

Beacon accepte uniquement son hôte canonique et les slugs enregistrés des
installations réclamées, avec le port attendu. Sur un sous-domaine, les API
privées restent liées au UUID de cette installation. Les mutations requièrent
l’origine exacte de la requête et le jeton CSRF ; les lectures portant un en-tête
Origin sont également contrôlées. Un suffixe ressemblant, un sous-domaine imbriqué
ou une autre installation ne passent pas ce contrôle.

La session HttpOnly, Secure en HTTPS et SameSite=Lax est partagée via
`Domain=cairn.build`. Cette décision impose que tous les sous-domaines de ce
domaine soient de confiance : **ne pas y héberger ni déléguer des sites contrôlés
par des utilisateurs**. Ces hôtes ne constituent pas une frontière de sécurité
pour le cookie partagé. Les autorisations côté serveur restent obligatoires.
La migration efface d’abord l’ancien cookie limité à l’hôte puis réémet le même
jeton, avec l’échéance restante ; elle ne crée pas de session et ne renouvelle
pas la preuve d’identité. Le nom du cookie conserve le contrat Android.

Connexion, passkeys, callbacks OAuth, confirmations d’identité, paramètres du
compte et notifications restent sur l’origine canonique. Le retour vers une
installation vérifie son appartenance au compte et l’origine complète. Les
commandes d’installation et URLs MCP continuent d’utiliser cette origine.

Lors de l’ouverture d’un ancien lien, une iframe limitée à l’origine canonique
transfère les brouillons de cette installation dans une boîte temporaire du
localStorage de l’origine cible : WebKit ne conserve pas le sessionStorage d’une
iframe après sa navigation au premier plan. Un identifiant aléatoire isole chaque
transfert et les onglets ; il apparaît brièvement dans la requête de navigation,
puis est retiré avant le routage. Il ne contient ni brouillon ni identifiant de
session. Après vérification du compte et de l’installation, l’application restaure
les brouillons dans le sessionStorage et supprime la boîte. La boîte expire après
cinq minutes ; les boîtes expirées sont purgées lors de la prochaine visite.

L’échange vérifie la source, l’origine, le compte et l’installation ; il
conserve les brouillons d’origine et n’écrase pas les nouveaux, y compris les
brouillons explicitement vidés. Leur contenu ne
transite pas par le backend. Le thème et l’installation récemment sélectionnée
utilisent des cookies de préférence non sensibles pour traverser les origines.

Un retour au mode désactivé retire le cookie partagé au profit du cookie limité
à l’hôte, sans changer la session serveur. Les anciens liens par sous-domaine
redirigent vers les chemins canoniques si le DNS et le proxy wildcard sont
conservés. Les brouillons restent dans leur stockage navigateur d’origine.
