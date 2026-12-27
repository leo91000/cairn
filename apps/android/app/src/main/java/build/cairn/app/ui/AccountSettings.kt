package build.cairn.app.ui

import android.os.Build
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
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
                "Empreinte, visage ou code du téléphone",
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
            leading = { RowMark(CairnIcons.Shield) },
            trailing = {
                HelpTip(
                    "Confirmer mon identité",
                    "Demandé avant un changement sensible, comme réactiver les notifications push.",
                )
                RowEnd(null)
            },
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
            text = "Ce changement est sensible. Confirmez votre identité pour continuer.",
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
internal fun ConfirmIdentitySheet(
    vm: CairnViewModel,
    state: Workspace,
    passkey: Boolean,
    credentials: CairnCredentials,
    text: String,
    details: @Composable ColumnScope.() -> Unit = {},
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
            Box(
                Modifier.align(Alignment.CenterHorizontally)
                    .size(72.dp)
                    .background(
                        MaterialTheme.colorScheme.primaryContainer,
                        RoundedCornerShape(24.dp),
                    ),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    CairnIcons.Shield,
                    null,
                    Modifier.size(34.dp),
                    tint = MaterialTheme.colorScheme.onPrimaryContainer,
                )
            }
            AuthTitle("C’est bien vous ?", text, style = MaterialTheme.typography.headlineSmall)
            details()
            ConnectionFeedbackNotice()
            state.error?.let { ErrorNotice(it, vm::clearMessage) }
            val sent = challenge
            if (sent != null) {
                Note(
                    "Utilisez le code du dernier e-mail.",
                    "Code de confirmation",
                    "Utilisez le code du dernier e-mail. Cairn en envoie un nouveau après l’expiration du précédent.",
                )
                OtpCodeField("Code de confirmation", code, { code = it }, enabled = !state.busy)
                MainAction(
                    "Confirmer",
                    enabled = !state.busy && code.length == EMAIL_CODE_LENGTH,
                ) {
                    vm.perform {
                        confirmAccountEmail(sent, code)
                        confirmed()
                    }
                }
            }
            if (passkey) {
                val confirm = {
                    vm.perform {
                        confirmAccountPasskey(credentials)
                        confirmed()
                    }
                }
                if (sent == null)
                    MainAction("Confirmer avec une passkey", CairnIcons.Key, !state.busy, confirm)
                else
                    SideAction(
                        "Utiliser une passkey",
                        Modifier.fillMaxWidth(),
                        CairnIcons.Key,
                        !state.busy,
                        confirm,
                    )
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
