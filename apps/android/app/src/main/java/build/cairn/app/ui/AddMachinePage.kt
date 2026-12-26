package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import java.util.Date

/**
 * Connects a machine: its name and isolation first, then the command and the one-time code. The
 * list behind it notices the machine and asks who may use it.
 */
@Composable
internal fun AddMachinePage(
    state: Workspace,
    /** The machine a guided backend switch replaces. */
    replacing: ExecutionNode?,
    name: String,
    changeName: (String) -> Unit,
    backend: String,
    changeBackend: (String) -> Unit,
    os: String,
    changeOs: (String) -> Unit,
    /** Null until the owner prefers a direct connection. */
    directAddress: String?,
    changeAddress: (String) -> Unit,
    enrollment: NodeEnrollment?,
    create: () -> Unit,
    forget: () -> Unit,
    back: () -> Unit,
) {
    val native = backend == NATIVE_BACKEND
    val linux = os == LINUX
    SignalPage(
        replacing?.let { "Passer en ${if (native) "natif" else "VM"}" } ?: "Ajouter une machine",
        back,
        Modifier.testTag("machine-add"),
        subtitle =
            replacing?.name
                ?: if (enrollment != null) "$name · ${if (native) "Natif" else "VM"}" else "",
        spacing = 14.dp,
    ) {
        if (enrollment != null) {
            EnrollmentSteps(enrollment)
            TextButton(onClick = forget) { Text("Créer un autre code") }
            return@SignalPage
        }
        Text(
            replacing?.let {
                "Installez le runtime ${if (native) "natif" else "VM Firecracker"} sur la machine de ${it.name}. Il s’inscrit comme une nouvelle machine ; une fois connectée et configurée, Cairn propose de révoquer ${it.name}. Les conversations gardent leur mode d’exécution, et celui de chaque agent se choisit sur sa fiche."
            }
                ?: "Connectez une machine Linux, Windows ou un Mac, puis choisissez qui peut l’utiliser.",
            style = MaterialTheme.typography.bodyMedium,
        )
        Field("Nom de la machine", name, changeName)
        if (replacing == null) {
            SignalSection("Système")
            Column(Modifier.selectableGroup()) {
                RadioRow("Linux", "VM isolées ou exécution native", linux) { changeOs(LINUX) }
                RowDivider(0.dp)
                RadioRow("Windows", "Exécution native administrateur uniquement", os == WINDOWS) {
                    changeOs(WINDOWS)
                }
                RowDivider(0.dp)
                RadioRow("macOS", "Exécution native administrateur uniquement", os == MACOS) {
                    changeOs(MACOS)
                }
            }
        }
        if (os == WINDOWS)
            Note(
                "Réservé aux personnes de confiance : les agents travaillent directement sur l’ordinateur, sans VM, avec les droits administrateur. Il n’y a pas de mode protégé. Windows 10 (1809 ou plus récent), Windows 11 ou Windows Server 2019 ou plus récent, en x86-64. Le navigateur géré par Cairn et Antigravity n’y sont pas encore disponibles."
            )
        if (os == MACOS)
            Note(
                "Réservé aux personnes de confiance : les agents travaillent directement sur le Mac, sans VM, avec tous les droits du compte qui installe Cairn. Il n’y a pas de mode protégé. Mac Apple Silicon avec macOS 14 ou plus récent."
            )
        if (replacing == null && linux) {
            SignalSection("Isolation")
            Column(Modifier.selectableGroup()) {
                RadioRow(
                    "VM isolées",
                    "Chaque conversation a sa machine virtuelle",
                    !native,
                ) {
                    changeBackend(VM_BACKEND)
                }
                RowDivider(0.dp)
                RadioRow("Natif", "Les agents travaillent directement sur l’hôte", native) {
                    changeBackend(NATIVE_BACKEND)
                }
            }
        }
        if (native && linux)
            Note(
                "Linux x86-64 avec systemd et un système de fichiers avec quotas de projet. Le GPU reste utilisable par le bureau, mais les travaux intensifs peuvent le ralentir. L’isolation est plus faible qu’une VM."
            )
        SignalSection("Connexion")
        Note(
            "Cairn met la machine en relation avec le manager : aucune adresse du manager, aucun certificat ni port ouvert n’est nécessaire. Ils se connectent directement quand les réseaux le permettent. Sinon, leurs échanges, disques des conversations compris, transitent par les serveurs de Cairn chiffrés de bout en bout : Cairn ne peut pas les lire."
        )
        if (directAddress == null)
            TextButton(onClick = { changeAddress("") }) { Text("Se connecter directement plutôt") }
        else {
            Field(
                "Adresse directe du manager",
                directAddress,
                changeAddress,
                keyboardOptions = InputKeyboards.Uri,
            )
            Note(
                "Facultatif. Une adresse sur le réseau local ou un VPN évite que le trafic de la machine passe par Cairn, même quand les réseaux empêchent une connexion directe. Utilisez HTTPS avec un certificat reconnu par la machine ; HTTP n’est accepté qu’en boucle locale pour les tests. C’est l’adresse du manager, pas celle de l’application."
            )
        }
        SignalButton(
            "Créer un code d’inscription",
            Modifier.fillMaxWidth(),
            enabled = !state.busy && name.isNotBlank(),
            height = 50.dp,
            expand = true,
            onClick = create,
        )
    }
}

@Composable
private fun EnrollmentSteps(enrollment: NodeEnrollment) {
    val native = enrollment.backend == NATIVE_BACKEND
    val command = enrollment.installCommand
    Text(
        if (command != null) "Lancez cette commande dessus" else "Inscrivez la machine",
        Modifier.semantics { heading() },
        style = MaterialTheme.typography.headlineSmall,
    )
    if (command != null) {
        Text(
            if (enrollment.os == WINDOWS)
                "Sur l’ordinateur Windows, ouvrez PowerShell avec « Exécuter en tant qu’administrateur »."
            else if (enrollment.os == MACOS)
                "Sur le Mac, avec les outils en ligne de commande Xcode installés, ouvrez Terminal dans le compte qui exécutera les agents."
            else if (native) "Linux x86-64 avec Python 3, curl, systemd et e2fsprogs."
            else "Linux x86-64 avec KVM, Docker, curl et systemd.",
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        CommandBlock(command)
        Row {
            CopyButton("Copier la commande", command)
            ShareButton(command)
        }
        Text(
            "Saisissez ce code à usage unique quand il est demandé. Il expire le ${Date(enrollment.expiresAt)}."
        )
    } else {
        Text(
            "Installation assistée indisponible : le master n’a pas d’image de machine épinglée. Définissez CAIRN_NODE_IMAGE sur le master avec l’image déployée et son digest (image@sha256:…), puis créez un nouveau code."
        )
        Text(
            "En attendant, une machine qui a déjà le binaire cairn correspondant peut s’inscrire avec cairn node-enroll et ce code à usage unique, qui expire le ${Date(enrollment.expiresAt)} :"
        )
    }
    CommandBlock(enrollment.code)
    CopyButton("Copier le code", enrollment.code, sensitive = true)
    SignalCard(Modifier.fillMaxWidth()) {
        SignalRow(
            "En attente de la machine",
            leading = { RowMark(CairnIcons.Server) },
        )
        Note(
            if (native)
                "Cette page la détecte dès qu’elle se connecte, ouvre sa configuration pour activer l’exécution native et choisir les personnes de confiance, puis demande quels agents peuvent l’utiliser."
            else
                "Cette page la détecte dès qu’elle se connecte et demande quels agents peuvent l’utiliser."
        )
    }
}

/** A command to run elsewhere: dark in both themes, like the terminal it goes to. */
@Composable
private fun CommandBlock(text: String) {
    SelectionContainer {
        Text(
            text,
            Modifier.fillMaxWidth()
                .background(Color(0xFF15131F), RoundedCornerShape(20.dp))
                .padding(horizontal = 16.dp, vertical = 14.dp),
            color = Color(0xFFF3F1EA),
            fontFamily = FontFamily.Monospace,
            style = MaterialTheme.typography.bodyMedium,
        )
    }
}
