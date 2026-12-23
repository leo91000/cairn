package build.cairn.app.ui

import android.os.Build
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.AccountSignInMethod

val LocalCairnCredentials = staticCompositionLocalOf<CairnCredentials?> { null }

internal const val DEFAULT_PASSKEY_NAME = "Téléphone"

@Composable
fun accountCredentials(): CairnCredentials {
    val context = LocalContext.current
    return LocalCairnCredentials.current ?: remember(context) { AndroidCairnCredentials(context) }
}

private fun methodName(kind: String) =
    when (kind) {
        "google" -> "Google"
        "github" -> "GitHub"
        "email" -> "E-mail"
        "passkey" -> "Passkey"
        else -> "Méthode de connexion"
    }

/** Beacon refuses to change how an account signs in without a proof from the last minutes. */
internal fun identityProofMissing(error: ApiException): Boolean =
    error.status == 403 &&
        listOf("Confirm your identity", "Confirmez votre identité").any {
            error.message.orEmpty().contains(it, ignoreCase = true)
        }

@Composable
fun AccountSettings(vm: CairnViewModel, state: Workspace) {
    val credentials = accountCredentials()
    val options = rememberAccountOptions(vm, state.origin)
    val account = state.session.account?.id
    var methods by remember(account) { mutableStateOf<List<AccountSignInMethod>?>(null) }
    var removing by remember(account) { mutableStateOf<AccountSignInMethod?>(null) }
    var naming by remember(account) { mutableStateOf(false) }
    var confirming by remember(account) { mutableStateOf(false) }
    // What the missing proof held back: it goes on once the person has confirmed.
    var held by remember(account) { mutableStateOf<(suspend CairnViewModel.() -> Unit)?>(null) }
    Poll("account-methods", 30_000) {
        try {
            methods = vm.accountMethods()
        } catch (error: Exception) {
            vm.report(error)
        }
    }

    fun change(action: suspend CairnViewModel.() -> Unit) = vm.perform {
        try {
            action()
        } catch (error: ApiException) {
            if (!identityProofMissing(error)) throw error
            held = action
            confirming = true
        }
    }

    Column(Modifier.fillMaxWidth()) {
        SignalSection("Se connecter avec", methods?.size)
        val known = methods
        if (known == null) LinearProgressIndicator(Modifier.fillMaxWidth())
        known?.forEachIndexed { index, method ->
            if (index > 0) RowDivider()
            val name = methodName(method.kind)
            SignalRow(
                name,
                method.label,
                leading = {
                    when (method.kind) {
                        "google" -> ProviderMark(AccountProvider.Google)
                        "github" -> ProviderMark(AccountProvider.GitHub)
                        "passkey" -> RowMark(CairnIcons.Key)
                        else -> RowMark(CairnIcons.File)
                    }
                },
                trailing = {
                    // The last way in stays.
                    if (known.size > 1)
                        ActionIcon(
                            "Retirer $name · ${method.label}",
                            CairnIcons.Trash,
                            enabled = !state.busy,
                        ) {
                            vm.clearMessage()
                            removing = method
                        }
                },
            )
        }

        SignalSection("Ajouter")
        if (Build.VERSION.SDK_INT >= 28)
            SignalRow(
                "Créer une passkey",
                "Avec l’empreinte, le visage ou le code du téléphone",
                leading = { RowMark(CairnIcons.Key) },
                enabled = !state.busy,
            ) {
                naming = true
            }
        listOf(AccountProvider.Google, AccountProvider.GitHub).filter(options::offers).forEach {
            provider ->
            RowDivider()
            SignalRow(
                "Associer ${provider.label}",
                leading = { ProviderMark(provider) },
                enabled = !state.busy,
            ) {
                change {
                    signIn(provider, credentials)
                    methods = accountMethods()
                }
            }
        }
        if (state.signInProvider != null)
            TextButton(onClick = vm::cancelSignIn, modifier = Modifier.fillMaxWidth()) {
                Text("Annuler la connexion")
            }

        SignalSection("Sécurité")
        SignalRow(
            "Confirmer mon identité",
            "Demandé avant un changement sensible, comme réactiver les notifications push",
            leading = { RowMark(CairnIcons.Shield) },
            enabled = !state.busy,
        ) {
            vm.clearMessage()
            confirming = true
        }
    }

    removing?.let { method ->
        val name = methodName(method.kind)
        Confirm(
            "Retirer $name ?",
            "Vous ne pourrez plus vous connecter avec $name (${method.label}).",
            state.busy,
            null,
            { removing = null },
        ) {
            removing = null
            change {
                removeAccountMethod(method.id)
                methods = accountMethods()
            }
        }
    }
    if (naming)
        PasskeyNameDialog(state.busy, close = { naming = false }) { label ->
            naming = false
            change {
                createAccountPasskey(label, credentials)
                methods = accountMethods()
                notify("Passkey créée.")
            }
        }
    if (confirming)
        ConfirmIdentitySheet(
            vm,
            state,
            passkey = Build.VERSION.SDK_INT >= 28 && methods.orEmpty().any { it.kind == "passkey" },
            credentials,
            close = {
                confirming = false
                held = null
            },
        ) {
            val next = held
            confirming = false
            held = null
            if (next != null) next() else notify("Identité confirmée.")
        }
}

@Composable
private fun ProviderMark(provider: AccountProvider) {
    Box(Modifier.size(40.dp), contentAlignment = Alignment.Center) { SocialProviderIcon(provider) }
}

@Composable
private fun PasskeyNameDialog(busy: Boolean, close: () -> Unit, create: (String) -> Unit) {
    var label by remember { mutableStateOf(DEFAULT_PASSKEY_NAME) }
    AlertDialog(
        onDismissRequest = close,
        title = { Text("Nouvelle passkey") },
        text = {
            OutlinedTextField(
                label,
                { label = it.take(80) },
                label = { Text("Nom de la passkey") },
                singleLine = true,
            )
        },
        confirmButton = {
            TextButton(onClick = { create(label) }, enabled = !busy && label.isNotBlank()) {
                Text("Créer")
            }
        },
        dismissButton = { TextButton(onClick = close) { Text("Annuler") } },
    )
}

/** Proves who holds the phone, with a passkey or a code by e-mail, then goes on. */
@Composable
@OptIn(ExperimentalMaterial3Api::class)
private fun ConfirmIdentitySheet(
    vm: CairnViewModel,
    state: Workspace,
    passkey: Boolean,
    credentials: CairnCredentials,
    close: () -> Unit,
    confirmed: suspend CairnViewModel.() -> Unit,
) {
    // Neither the challenge nor the code enters saved instance state.
    var challenge by remember { mutableStateOf<String?>(null) }
    var code by remember { mutableStateOf("") }
    ModalBottomSheet(
        onDismissRequest = close,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
    ) {
        Column(
            Modifier.verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(bottom = 20.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text("C’est bien vous ?", style = MaterialTheme.typography.headlineSmall)
            Text(
                "Ce changement est sensible. Confirmez votre identité pour continuer.",
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            ConnectionFeedbackNotice()
            state.error?.let { ErrorNotice(it, vm::clearMessage) }
            val sent = challenge
            if (sent != null) {
                Text(
                    "Utilisez le code du dernier e-mail. Cairn en envoie un nouveau après l’expiration du précédent.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                OtpCodeField("Code de confirmation", code, { code = it }, enabled = !state.busy)
                SignalButton(
                    "Confirmer",
                    Modifier.fillMaxWidth(),
                    enabled = !state.busy && code.length == EMAIL_CODE_LENGTH,
                    expand = true,
                ) {
                    vm.perform {
                        confirmAccountEmail(sent, code)
                        confirmed()
                    }
                }
            }
            if (passkey && sent == null)
                SignalButton(
                    "Confirmer avec une passkey",
                    Modifier.fillMaxWidth(),
                    CairnIcons.Key,
                    enabled = !state.busy,
                    expand = true,
                ) {
                    vm.perform {
                        confirmAccountPasskey(credentials)
                        confirmed()
                    }
                }
            TextButton(
                onClick = {
                    vm.perform {
                        // The same code answers the new challenge until it expires: keep it.
                        challenge = accountConfirmationCode().challenge
                    }
                },
                enabled = !state.busy,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(if (sent == null) "Recevoir un code de confirmation" else "Redemander le code")
            }
            if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        }
    }
}
