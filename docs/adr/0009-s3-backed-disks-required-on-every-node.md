> Statut : Remplacée. [ADR-0055](0055-ublk-only-vm-storage.md) pour le transport FUSE, [ADR-0019](0019-booted-vms-with-ready-codex.md) pour le retrait du préchauffage anonyme, [ADR-0070](0070-automatic-native-disk-growth.md) pour l’agrandissement des disques plats natifs et [ADR-0083](0083-local-conversation-disks-without-s3.md) : les disques de travail restent locaux à leur node, sans S3. Le journal local comme format unique du disque, dernière partie applicable, est remplacé par l’[ADR-0088](0088-native-directories-and-direct-vm-images.md) et retiré par [#913](https://github.com/leo91000/cairn/pull/913) (`64c824567`).

# Disques S3 obligatoires sur toutes les nodes

Le stockage à la demande devient le seul mode d’exécution des conversations isolées. Chaque nouvelle VM démarre avec un journal local durable et un manifeste de blocs publié sur S3. Le manager doit disposer de la configuration S3 ; chaque node d’exécution doit disposer de FUSE et pouvoir lire les blocs via le manager. Les limites de cache, la réserve de disque et la cadence de synchronisation restent configurables par node, mais il n’existe plus d’activation par node.

Le déplacement publie les dernières écritures de la source, clôt son droit d’exécution, puis monte le disque publié sur la destination. Une panne de la source avant publication permet seulement une reprise depuis le dernier état publié. La destination ne télécharge pas tout le disque avant de démarrer. La restauration complète vers une image locale et la migration automatique des anciennes images locales sont supprimées.

Chaque réservation démarre une VM avec le journal et le droit de lecture de sa conversation. Le préchauffage anonyme d’une image locale est supprimé. La reprise évite le téléchargement complet du disque, mais conserve le coût du démarrage de Firecracker et de l’agent de code.

L’agrandissement ext4 reste une opération exceptionnelle : les outils actuels nécessitent une image locale temporaire, ensuite reconvertie en journal avant tout démarrage. Il peut donc demander le téléchargement complet et suffisamment de disque libre. Le journal d’origine est conservé jusqu’à l’installation durable du nouveau. L’agrandissement conserve son droit de lecture et la progression des générations, afin que la publication suivante libère les anciennes références S3. Cette limite ne s’applique ni aux reprises de même taille ni aux déplacements entre nodes.

Ce choix réduit les parcours de disque et évite qu’une node démarre silencieusement en mode local non synchronisé. Il impose S3 au manager et FUSE à chaque node avant une nouvelle exécution. Les anciennes conversations qui possèdent encore une image locale doivent être supprimées avant le déploiement de cette version ; leur disque n’est ni converti ni effacé automatiquement par le nouveau code. Le propriétaire a accepté cette suppression. Les écritures restent synchronisées de manière asynchrone selon l’ADR-0008.

Cette décision remplace l’activation par node et la migration progressive des ADR-0006 et ADR-0007, ainsi que le suivi dm-era des disques locaux de l’ADR-0005.

L’[agrandissement natif automatique](0070-automatic-native-disk-growth.md) remplace la restriction de l’image temporaire pour les disques plats natifs sur un kernel compatible. Les disques Firecracker conservent leur parcours existant.
