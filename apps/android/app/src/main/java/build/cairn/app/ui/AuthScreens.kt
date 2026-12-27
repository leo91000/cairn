package build.cairn.app.ui

import android.content.ActivityNotFoundException
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ColorMatrix
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.imageResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import build.cairn.app.R
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import kotlin.math.roundToInt
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay

/*
 * The pages outside the workspace: signing in, the first machine, and an installation or a server
 * that cannot be reached. The cairn itself tells where the person stands: lit stones are done.
 */

/** Where each stone starts in the icon, in percent of its box, from the bottom stone up. */
private val StoneOutlines =
    listOf(
        listOf(0f to 63f, 28f to 62.5f, 31f to 57.5f, 42f to 56f, 55f to 53.5f, 64.5f to 50f),
        listOf(0f to 42.5f, 45f to 42.5f, 52f to 43.6f, 60f to 43.6f, 64f to 41f),
    )

/** The three stones of the icon without its margins; those not [lit] yet stay grey. */
@Composable
internal fun CairnStones(lit: Int, width: Dp, modifier: Modifier = Modifier) {
    val image = androidx.compose.ui.graphics.ImageBitmap.imageResource(R.drawable.ic_cairn)
    val grey = remember { ColorFilter.colorMatrix(ColorMatrix().apply { setToSaturation(0f) }) }
    Canvas(modifier.size(width, width * (198f / 208f))) {
        // The stones fill 208 × 198 of the icon's 432, from (112, 120).
        val unit = size.width / 208f
        val box = 432f * unit
        val origin = Offset(-112f * unit, -120f * unit)
        fun stones(alpha: Float = 1f, filter: ColorFilter? = null) =
            drawImage(
                image,
                dstOffset = IntOffset(origin.x.roundToInt(), origin.y.roundToInt()),
                dstSize = IntSize(box.roundToInt(), box.roundToInt()),
                alpha = alpha,
                colorFilter = filter,
            )
        // Not clipped to the stones: their glow reaches further, as in the icon.
        if (lit < 3) stones(0.28f, grey)
        if (lit >= 3) stones()
        else if (lit > 0) {
            val outline = StoneOutlines[lit - 1]
            val path = Path()
            fun point(x: Float, y: Float) =
                Offset(origin.x + box * x / 100f, origin.y + box * y / 100f)
            outline.forEachIndexed { index, (x, y) ->
                val at = point(x, y)
                if (index == 0) path.moveTo(at.x, at.y) else path.lineTo(at.x, at.y)
            }
            listOf(point(100f, outline.last().second), point(100f, 100f), point(0f, 100f)).forEach {
                path.lineTo(it.x, it.y)
            }
            path.close()
            clipPath(path) { stones() }
        }
    }
}

/**
 * A page outside the workspace. [bottom] stays at the foot while there is room and scrolls with the
 * page otherwise; [dock] always stays above the keyboard.
 */
@Composable
internal fun AuthPage(
    header: @Composable RowScope.() -> Unit = {},
    dock: @Composable () -> Unit = {},
    bottom: @Composable ColumnScope.() -> Unit = {},
    scrollToEnd: Any? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val scroll = rememberScrollState()
    LaunchedEffect(scrollToEnd, scroll.maxValue) {
        if (scrollToEnd != null) scroll.animateScrollTo(scroll.maxValue)
    }
    AuthBackdrop {
        Column(
            Modifier.fillMaxSize()
                .systemBarsPadding()
                .imePadding()
                .wrapContentWidth(Alignment.CenterHorizontally)
                .widthIn(max = 520.dp)
                .fillMaxWidth()
        ) {
            Row(
                Modifier.fillMaxWidth()
                    .heightIn(min = 56.dp)
                    .padding(horizontal = 12.dp, vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                content = header,
            )
            BoxWithConstraints(Modifier.weight(1f)) {
                val room = maxHeight
                Column(
                    Modifier.verticalScroll(scroll)
                        .fillMaxWidth()
                        .heightIn(min = room)
                        .padding(horizontal = 16.dp),
                    verticalArrangement = Arrangement.SpaceBetween,
                ) {
                    Column(Modifier.fillMaxWidth().padding(bottom = 24.dp), content = content)
                    Column(
                        Modifier.fillMaxWidth().padding(bottom = 16.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                        content = bottom,
                    )
                }
            }
            dock()
        }
    }
}

@Composable
internal fun AuthTitle(
    title: String,
    text: String,
    modifier: Modifier = Modifier,
    centered: Boolean = true,
    style: TextStyle = MaterialTheme.typography.headlineLarge,
) {
    Column(
        modifier.fillMaxWidth(),
        horizontalAlignment = if (centered) Alignment.CenterHorizontally else Alignment.Start,
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(
            title,
            Modifier.semantics { heading() },
            style = style.copy(lineBreak = LineBreak.Heading),
            textAlign = if (centered) TextAlign.Center else TextAlign.Start,
        )
        Text(
            text,
            Modifier.widthIn(max = 340.dp),
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = if (centered) TextAlign.Center else TextAlign.Start,
        )
    }
}

@Composable
internal fun MainAction(
    text: String,
    icon: ImageVector? = null,
    enabled: Boolean = true,
    onClick: () -> Unit,
) =
    SignalButton(
        text,
        Modifier.fillMaxWidth(),
        icon,
        container = MaterialTheme.colorScheme.primary,
        content = MaterialTheme.colorScheme.onPrimary,
        enabled = enabled,
        height = 52.dp,
        expand = true,
        onClick = onClick,
    )

@Composable
internal fun SideAction(
    text: String,
    modifier: Modifier = Modifier,
    icon: ImageVector? = null,
    enabled: Boolean = true,
    onClick: () -> Unit,
) =
    SignalButton(
        text,
        modifier,
        icon,
        container = MaterialTheme.colorScheme.surface,
        content = MaterialTheme.colorScheme.onSurface,
        enabled = enabled,
        border = true,
        height = 48.dp,
        expand = true,
        onClick = onClick,
    )

/** What this server lets people sign in with; e-mail alone while that is unknown. */
@Composable
internal fun rememberAccountOptions(vm: CairnViewModel, origin: String): AccountOptions {
    var options by remember(origin) { mutableStateOf(AccountOptions()) }
    LaunchedEffect(origin) {
        if (origin.isNotBlank())
            try {
                options = vm.accountOptions()
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                /* Email sign-in remains available when provider discovery fails. */
            }
    }
    return options
}

internal fun AccountOptions.offers(provider: AccountProvider): Boolean =
    when (provider) {
        AccountProvider.Passkey -> passkeys && Build.VERSION.SDK_INT >= 28
        AccountProvider.Google -> google
        AccountProvider.GitHub -> github
    }

/** The session is kept, but the server did not answer. */
@Composable
internal fun UnreachableScreen(state: Workspace, retry: () -> Unit) {
    AuthPage(
        bottom = {
            if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            MainAction("Réessayer", CairnIcons.Retry, !state.busy, retry)
        }
    ) {
        CairnStones(
            0,
            170.dp,
            Modifier.align(Alignment.CenterHorizontally).padding(top = 72.dp, bottom = 28.dp),
        )
        AuthTitle(
            "Cairn est injoignable",
            "Vérifiez votre réseau. Vous restez connecté sur ce téléphone, et vos agents continuent de travailler.",
        )
    }
}

private class RememberedSignIn(val value: LastSignIn?)

@Composable
internal fun LoginScreen(vm: CairnViewModel, state: Workspace) {
    LaunchedEffect(Unit) { Analytics.trackScreen("sign_in") }
    val credentials = accountCredentials()
    val options = rememberAccountOptions(vm, state.origin)
    var email by rememberSaveable(state.origin) { mutableStateOf("") }
    var resendCooldown by rememberSaveable(state.origin) { mutableIntStateOf(0) }
    // Correcting the address goes to the e-mail field, whoever signed in last.
    var otherAddress by rememberSaveable(state.origin) { mutableStateOf(false) }
    var remembered by remember(state.origin) { mutableStateOf<RememberedSignIn?>(null) }
    LaunchedEffect(state.origin) { remembered = RememberedSignIn(vm.lastSignIn()) }

    fun requestCode(address: String) = vm.perform {
        requestEmailCode(address)
        resendCooldown = 30
    }
    LaunchedEffect(state.emailForCode, resendCooldown) {
        if (state.emailForCode != null && resendCooldown > 0) {
            delay(1000)
            resendCooldown--
        }
    }

    val last = remembered
    when {
        state.origin.isBlank() ->
            AuthPage {
                CairnStones(
                    3,
                    170.dp,
                    Modifier.align(Alignment.CenterHorizontally)
                        .padding(top = 48.dp, bottom = 24.dp),
                )
                AuthTitle(
                    "Bienvenue dans Cairn",
                    "Beacon n’est pas configuré dans cette version de l’application.",
                )
            }
        state.emailForCode != null ->
            CodeStep(
                vm,
                state,
                state.emailForCode,
                resendCooldown,
                resend = { requestCode(state.emailForCode) },
                changeEmail = {
                    email = state.emailForCode
                    otherAddress = true
                    resendCooldown = 0
                    vm.changeEmail()
                },
            )
        state.signInProvider == AccountProvider.GitHub ->
            GitHubStep(
                reopen = { vm.restartSignIn(AccountProvider.GitHub, credentials) },
                cancel = vm::cancelSignIn,
            )
        last == null -> AuthBackdrop {}
        last.value != null && !otherAddress ->
            ReturningStep(
                state,
                last.value,
                last.value.provider?.takeIf(options::offers),
                passkey = options.offers(AccountProvider.Passkey),
                signIn = { vm.perform { signIn(it, credentials) } },
                cancel = vm::cancelSignIn,
                requestCode = { requestCode(last.value.email) },
                dismissError = vm::clearMessage,
                forget = {
                    vm.perform {
                        forgetLastSignIn()
                        remembered = RememberedSignIn(null)
                    }
                },
            )
        else ->
            WelcomeStep(
                state,
                options,
                email,
                change = { email = it },
                signIn = { vm.perform { signIn(it, credentials) } },
                cancel = vm::cancelSignIn,
                requestCode = { requestCode(email) },
                dismissError = vm::clearMessage,
            )
    }
}

private val MailDomains = listOf("@gmail.com", "@outlook.com", "@proton.me")

@Composable
private fun WelcomeStep(
    state: Workspace,
    options: AccountOptions,
    email: String,
    change: (String) -> Unit,
    signIn: (AccountProvider) -> Unit,
    cancel: () -> Unit,
    requestCode: () -> Unit,
    dismissError: () -> Unit,
) {
    val focus = LocalFocusManager.current
    var typing by remember { mutableStateOf(false) }
    val providers =
        listOf(AccountProvider.Passkey, AccountProvider.Google, AccountProvider.GitHub)
            .filter(options::offers)
    BackHandler(enabled = typing) { focus.clearFocus() }
    AuthPage(
        header = {
            if (typing) RoundAction("Retour", CairnIcons.Back) { focus.clearFocus() }
        },
        // An answer that arrives under the fold comes into view.
        scrollToEnd = state.error,
        dock = {
            EmailDock(
                email,
                change,
                busy = state.busy,
                focused = { typing = it },
                send = requestCode,
            )
        },
        bottom = {
            state.error?.let { ErrorNotice(it, dismissError) }
            if (typing) {
                val name = email.substringBefore('@')
                if (name.isNotBlank() && '.' !in email.substringAfter('@', ""))
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(7.dp)) {
                        MailDomains.forEach { SideChip(it) { change(name.trim() + it) } }
                    }
            } else {
                if (state.signInProvider != null) CancelSignIn(cancel)
                if (providers.isNotEmpty()) {
                    ProviderPills(providers, !state.busy, signIn)
                    Text(
                        "ou avec votre e-mail, inscrit ou pas encore",
                        Modifier.fillMaxWidth().padding(top = 6.dp),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        textAlign = TextAlign.Center,
                    )
                }
            }
        },
    ) {
        if (typing) {
            CairnStones(3, 86.dp, Modifier.padding(top = 8.dp, bottom = 18.dp))
            AuthTitle(
                "Votre adresse e-mail",
                "On vous envoie un code. Si vous n’avez pas de compte, il se crée tout seul.",
                centered = false,
            )
        } else {
            CairnStones(
                3,
                200.dp,
                Modifier.align(Alignment.CenterHorizontally).padding(top = 12.dp, bottom = 22.dp),
            )
            AuthTitle(
                "Vos agents, dans votre poche",
                "Ils travaillent sur vos machines. Vous suivez, répondez et relancez d’ici.",
                Modifier.widthIn(max = 340.dp).align(Alignment.CenterHorizontally),
            )
        }
    }
}

@Composable
private fun CancelSignIn(cancel: () -> Unit) {
    TextButton(onClick = cancel, modifier = Modifier.fillMaxWidth()) {
        Text("Annuler la connexion")
    }
}

@Composable
private fun SideChip(text: String, icon: ImageVector? = null, onClick: () -> Unit) =
    SignalButton(
        text,
        icon = icon,
        container = MaterialTheme.colorScheme.surface,
        content = MaterialTheme.colorScheme.onSurface,
        border = true,
        height = 40.dp,
        onClick = onClick,
    )

/** Side by side while their names fit, on several lines otherwise. */
@Composable
private fun ProviderPills(
    providers: List<AccountProvider>,
    enabled: Boolean,
    signIn: (AccountProvider) -> Unit,
) {
    FlowRow(
        Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        providers.forEach { provider ->
            Surface(
                onClick = { signIn(provider) },
                enabled = enabled,
                modifier =
                    Modifier.weight(1f).heightIn(min = 48.dp).semantics {
                        contentDescription = "Continuer avec ${provider.label}"
                    },
                shape = CircleShape,
                color = MaterialTheme.colorScheme.surface,
                border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
            ) {
                Row(
                    // The description above says it whole; the button keeps its own action.
                    Modifier.padding(horizontal = 12.dp).clearAndSetSemantics {},
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement =
                        Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
                ) {
                    SocialProviderIcon(provider)
                    Text(
                        if (provider == AccountProvider.Passkey) "Passkey" else provider.label,
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

/** The rounded field a page ends with, like the one conversations are written in. */
@Composable
private fun DockFrame(attention: Boolean = false, content: @Composable RowScope.() -> Unit) {
    Surface(
        Modifier.fillMaxWidth().padding(horizontal = 12.dp).padding(bottom = 10.dp),
        shape = RoundedCornerShape(30.dp),
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        border =
            BorderStroke(
                1.dp,
                if (attention) signal.attention else MaterialTheme.colorScheme.outlineVariant,
            ),
        shadowElevation = 4.dp,
    ) {
        Row(
            Modifier.padding(7.dp),
            verticalAlignment = Alignment.CenterVertically,
            content = content,
        )
    }
}

@Composable
private fun EmailDock(
    email: String,
    change: (String) -> Unit,
    busy: Boolean,
    focused: (Boolean) -> Unit,
    send: () -> Unit,
) {
    val ready = email.isNotBlank() && !busy
    DockFrame {
        BasicTextField(
            email,
            change,
            Modifier.weight(1f)
                .onFocusChanged { focused(it.isFocused) }
                .semantics {
                    contentDescription = "Adresse e-mail"
                    contentType = ContentType.EmailAddress
                },
            singleLine = true,
            textStyle =
                MaterialTheme.typography.bodyLarge.copy(
                    color = MaterialTheme.colorScheme.onSurface
                ),
            cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
            keyboardOptions =
                KeyboardOptions(keyboardType = KeyboardType.Email, imeAction = ImeAction.Send),
            keyboardActions = KeyboardActions(onSend = { if (ready) send() }),
            decorationBox = { field ->
                Box(
                    Modifier.heightIn(min = 48.dp).padding(start = 16.dp, end = 8.dp),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    if (email.isEmpty())
                        Text(
                            "vous@exemple.fr",
                            Modifier.clearAndSetSemantics {},
                            style = MaterialTheme.typography.bodyLarge,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    field()
                }
            },
        )
        if (busy)
            Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) {
                CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
            }
        else
            RoundAction(
                "Recevoir un code",
                CairnIcons.Up,
                container = MaterialTheme.colorScheme.primary,
                content = MaterialTheme.colorScheme.onPrimary,
                enabled = ready,
                onClick = send,
            )
    }
}

/** Whoever signed in last on this phone, with the way they did. */
@Composable
private fun ReturningStep(
    state: Workspace,
    last: LastSignIn,
    /** Null for a code by e-mail, or when this server no longer offers the provider. */
    provider: AccountProvider?,
    /** Offered whatever came last: one may have been created since. */
    passkey: Boolean,
    signIn: (AccountProvider) -> Unit,
    cancel: () -> Unit,
    requestCode: () -> Unit,
    dismissError: () -> Unit,
    forget: () -> Unit,
) {
    AuthPage(
        scrollToEnd = state.error,
        bottom = {
            state.error?.let { ErrorNotice(it, dismissError) }
            Surface(
                shape = RoundedCornerShape(22.dp),
                color = MaterialTheme.colorScheme.surface,
                border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
            ) {
                Row(
                    Modifier.fillMaxWidth().padding(16.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    AccountInitial(last.email, 44.dp)
                    Column {
                        Text(
                            last.email,
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            "Dernière connexion avec ${last.provider?.label ?: "un code par e-mail"}",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
            if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            if (state.signInProvider != null) CancelSignIn(cancel)
            if (provider == null) MainAction("Recevoir un code", null, !state.busy, requestCode)
            else
                MainAction(
                    "Continuer avec ${provider.label}",
                    when (provider) {
                        AccountProvider.Passkey -> CairnIcons.Key
                        AccountProvider.GitHub -> AuthIcons.GitHub
                        AccountProvider.Google -> null
                    },
                    !state.busy,
                ) {
                    signIn(provider)
                }
            if (passkey && provider != AccountProvider.Passkey)
                SideAction(
                    "Utiliser une passkey",
                    Modifier.fillMaxWidth(),
                    CairnIcons.Key,
                    !state.busy,
                ) {
                    signIn(AccountProvider.Passkey)
                }
            if (provider != null)
                SideAction(
                    "Recevoir un code",
                    Modifier.fillMaxWidth(),
                    enabled = !state.busy,
                    onClick = requestCode,
                )
            SideAction(
                "Autre compte",
                Modifier.fillMaxWidth(),
                enabled = !state.busy,
                onClick = forget,
            )
        },
    ) {
        CairnStones(
            3,
            170.dp,
            Modifier.align(Alignment.CenterHorizontally).padding(top = 24.dp, bottom = 26.dp),
        )
        AuthTitle("Content de vous revoir", "Vos agents ont continué sans vous.")
    }
}

@Composable
internal fun AccountInitial(email: String, size: Dp) {
    Box(
        Modifier.size(size)
            .background(MaterialTheme.colorScheme.primaryContainer, CircleShape)
            .clearAndSetSemantics {},
        contentAlignment = Alignment.Center,
    ) {
        Text(
            initial(email.substringBefore('@')),
            style =
                if (size < 36.dp) MaterialTheme.typography.labelMedium
                else MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.Bold,
            color = MaterialTheme.colorScheme.onPrimaryContainer,
        )
    }
}

@Composable
private fun GitHubStep(reopen: () -> Unit, cancel: () -> Unit) {
    BackHandler(onBack = cancel)
    AuthPage(
        header = { RoundAction("Annuler la connexion", CairnIcons.Close, onClick = cancel) },
        bottom = {
            MainAction("Rouvrir GitHub", CairnIcons.External, onClick = reopen)
            TextButton(
                onClick = cancel,
                modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
            ) {
                Text("Choisir une autre méthode", color = MaterialTheme.colorScheme.onSurface)
            }
        },
    ) {
        Column(
            Modifier.align(Alignment.CenterHorizontally).padding(top = 72.dp, bottom = 28.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Box(
                Modifier.size(92.dp).background(signal.ink, RoundedCornerShape(28.dp)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(AuthIcons.GitHub, null, Modifier.size(46.dp), tint = signal.onInk)
            }
            LinearProgressIndicator(Modifier.width(92.dp))
        }
        AuthTitle(
            "Terminez sur GitHub",
            "La page s’ouvre dans votre navigateur. Revenez ici ensuite, la connexion se fera toute seule.",
        )
    }
}

/** Eight digits on their own, in one or two groups, as the e-mail writes them. */
internal fun codeIn(text: String): String? =
    Regex("""(?<!\d)(\d{4})[ \u00A0-]?(\d{4})(?!\d)""").find(text)?.let {
        it.groupValues[1] + it.groupValues[2]
    }

/** Reads the clipboard: only ever called for a tap, since Android tells the person about it. */
private fun copiedCode(context: Context): String? {
    val clipboard = context.getSystemService(ClipboardManager::class.java)
    val copied = clipboard.primaryClip?.takeIf { it.itemCount > 0 } ?: return null
    return codeIn(copied.getItemAt(0).coerceToText(context).toString())
}

private fun openMail(context: Context): Boolean =
    try {
        context.startActivity(
            Intent.makeMainSelectorActivity(Intent.ACTION_MAIN, Intent.CATEGORY_APP_EMAIL)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
        true
    } catch (_: ActivityNotFoundException) {
        false
    }

@Composable
private fun CodeStep(
    vm: CairnViewModel,
    state: Workspace,
    email: String,
    cooldown: Int,
    resend: () -> Unit,
    changeEmail: () -> Unit,
) {
    val context = LocalContext.current
    // Verification codes never enter saved instance state.
    var code by remember(email) { mutableStateOf("") }
    // A complete code is sent once on its own. Correcting it then takes a tap: each try counts.
    var tried by remember(email) { mutableStateOf(false) }
    var hint by remember(email) { mutableStateOf<String?>(null) }
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    BackHandler(enabled = !state.busy, onBack = changeEmail)

    fun verify(value: String) {
        code = value
        tried = true
        hint = null
        vm.perform {
            verifyEmailCode(value)
            code = ""
        }
    }

    AuthPage(
        header = {
            RoundAction("Retour", CairnIcons.Back, enabled = !state.busy, onClick = changeEmail)
            Spacer(Modifier.weight(1f))
            SideChip("Ouvrir mes e-mails", CairnIcons.External) {
                hint = if (openMail(context)) null else "Aucune application d’e-mail trouvée."
            }
        },
        dock = {
            // Beside the field, above any keyboard: a corrected code only leaves with this tap.
            if (!state.busy && code.length == EMAIL_CODE_LENGTH)
                Box(Modifier.padding(horizontal = 16.dp).padding(bottom = 8.dp)) {
                    MainAction("Se connecter") { verify(code) }
                }
            DockFrame(attention = state.error != null) {
                OtpCodeField(
                    "Code reçu par e-mail",
                    code,
                    { value ->
                        if (!state.busy && value != code) {
                            code = value
                            if (value.isEmpty()) tried = false
                            if (state.error != null) vm.clearMessage()
                            if (value.length == EMAIL_CODE_LENGTH && !tried) verify(value)
                        }
                    },
                    Modifier.weight(1f).focusRequester(focus),
                    labelShown = false,
                    refused = state.error != null,
                )
            }
        },
        bottom = {
            if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            else if (code.isEmpty())
                SideChip("Coller le code", CairnIcons.Copy) {
                    val copied = copiedCode(context)
                    if (copied != null) verify(copied)
                    else hint = "Le presse-papiers ne contient pas de code à 8 chiffres."
                }
        },
        scrollToEnd = hint,
    ) {
        Column(
            Modifier.padding(top = 8.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            CairnSays("Quelle est votre adresse e-mail ?")
            Surface(
                onClick = changeEmail,
                enabled = !state.busy,
                modifier = Modifier.align(Alignment.End).heightIn(min = 48.dp),
                shape = RoundedCornerShape(20.dp),
                color = MaterialTheme.colorScheme.primaryContainer,
                contentColor = MaterialTheme.colorScheme.onPrimaryContainer,
            ) {
                FlowRow(
                    Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    itemVerticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(email, style = MaterialTheme.typography.bodyLarge)
                    Text(
                        "Modifier",
                        Modifier.semantics { contentDescription = "Changer d’adresse e-mail" },
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }
            CairnSays("C’est parti ! Tapez les 8 chiffres que vous venez de recevoir.")
            state.error?.let { CairnSays(it, refused = true) }
            Column(Modifier.padding(start = 44.dp)) {
                Text(
                    "Un code est valable jusqu’à 10 minutes après son envoi. Cairn en envoie un nouveau après l’expiration du précédent.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                TextButton(
                    onClick = {
                        code = ""
                        tried = false
                        resend()
                    },
                    enabled = !state.busy && cooldown == 0,
                    contentPadding = PaddingValues(0.dp),
                ) {
                    Text(if (cooldown > 0) "Réessayer dans $cooldown s" else "Demander un code")
                }
                hint?.let {
                    Text(
                        it,
                        Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
            }
        }
    }
}

/** One line of the exchange, said by the cairn. */
@Composable
private fun CairnSays(text: String, refused: Boolean = false) {
    val sight = remember { BringIntoViewRequester() }
    if (refused)
        LaunchedEffect(text) {
            // Once laid out: more follows it, so the end of the page would hide it again.
            withFrameNanos {}
            sight.bringIntoView()
        }
    Row(
        Modifier.fillMaxWidth().bringIntoViewRequester(sight).padding(end = 32.dp),
        verticalAlignment = Alignment.Bottom,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        CairnStones(3, 34.dp)
        val shape = RoundedCornerShape(20.dp, 20.dp, 20.dp, 6.dp)
        Text(
            text,
            Modifier.background(
                    if (refused) signal.attentionSoft else MaterialTheme.colorScheme.surface,
                    shape,
                )
                .then(
                    if (refused) Modifier.semantics { liveRegion = LiveRegionMode.Assertive }
                    else Modifier.border(1.dp, MaterialTheme.colorScheme.outlineVariant, shape)
                )
                .padding(horizontal = 16.dp, vertical = 12.dp),
            style = MaterialTheme.typography.bodyLarge,
            color = if (refused) signal.attention else MaterialTheme.colorScheme.onSurface,
        )
    }
}

/** Right after a first sign-in with a code, while the server still holds that proof. */
@Composable
internal fun PasskeyOfferScreen(vm: CairnViewModel, state: Workspace) {
    val credentials = accountCredentials()
    val later = { vm.perform { declinePasskey() } }
    BackHandler(enabled = !state.busy, onBack = later)
    AuthPage(
        bottom = {
            // An installation may already be open behind this page: say when it is out of reach.
            ConnectionFeedbackNotice()
            state.error?.let { ErrorNotice(it, vm::clearMessage) }
            if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            MainAction("Créer ma passkey", CairnIcons.Key, !state.busy) {
                vm.perform {
                    try {
                        createAccountPasskey(DEFAULT_PASSKEY_NAME, credentials)
                    } catch (error: ApiException) {
                        if (!identityProofMissing(error)) throw error
                        // The code only vouches for a few minutes. The account page asks again.
                        closePasskeyOffer()
                        notify(
                            "Le délai est passé. Créez votre passkey depuis Compte et connexion."
                        )
                        return@perform
                    }
                    closePasskeyOffer()
                    notify("Passkey créée.")
                }
            }
            TextButton(
                onClick = later,
                enabled = !state.busy,
                modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
            ) {
                Text("Plus tard", color = MaterialTheme.colorScheme.onSurface)
            }
        }
    ) {
        Box(
            Modifier.align(Alignment.CenterHorizontally)
                .padding(top = 56.dp, bottom = 28.dp)
                .size(112.dp)
                .background(
                    MaterialTheme.colorScheme.primaryContainer,
                    RoundedCornerShape(36.dp),
                ),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                CairnIcons.Key,
                null,
                Modifier.size(52.dp),
                tint = MaterialTheme.colorScheme.onPrimaryContainer,
            )
        }
        AuthTitle(
            "La prochaine fois, sans code",
            "Une passkey vous connecte avec votre empreinte, votre visage ou le code du téléphone.",
        )
    }
}

/** A signed-in account that no installation is open to. */
@Composable
internal fun NoInstallationScreen(vm: CairnViewModel, state: Workspace) {
    val context = LocalContext.current
    val email = state.session.account?.email.orEmpty()
    val origin = state.origin.trimEnd('/')
    fun openBrowser(path: String) {
        runCatching { browse(context, "$origin/$path") }
            .onFailure {
                vm.notify(
                    "Impossible d’ouvrir le navigateur. Vérifiez qu’un navigateur est activé, puis réessayez."
                )
            }
    }

    var account by rememberSaveable { mutableStateOf(false) }
    if (account) {
        BackHandler { account = false }
        Box(Modifier.fillMaxSize().systemBarsPadding()) {
            SignalPage(
                "Compte et connexion",
                back = { account = false },
                subtitle = email,
                spacing = 16.dp,
            ) {
                state.error?.let { ErrorNotice(it, vm::clearMessage) }
                AccountSettings(vm, state)
                NotificationSettings(vm)
                PerformanceSettings(vm)
                SignOutRow(state.busy) { vm.perform { logout() } }
            }
        }
        return
    }
    AuthPage(
        header = {
            Spacer(Modifier.weight(1f))
            Surface(
                onClick = { account = true },
                modifier =
                    Modifier.heightIn(min = 48.dp).semantics {
                        contentDescription = "Compte et connexion : $email"
                    },
                shape = CircleShape,
                color = MaterialTheme.colorScheme.surface,
                border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
            ) {
                Row(
                    Modifier.padding(start = 10.dp, end = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(9.dp),
                ) {
                    AccountInitial(email, 28.dp)
                    Text(
                        email,
                        Modifier.weight(1f, fill = false),
                        style = MaterialTheme.typography.bodyMedium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Icon(CairnIcons.Right, null, Modifier.size(15.dp))
                }
            }
        },
        scrollToEnd = state.error,
        bottom = {
            if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            state.error?.let { ErrorNotice(it, vm::clearMessage) }
            Row(
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    CairnIcons.Shield,
                    null,
                    Modifier.size(19.dp),
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Note(
                    "Cairn relie votre téléphone et votre machine. Il ne garde pas vos conversations."
                )
            }
        },
    ) {
        Row(
            Modifier.padding(top = 4.dp, bottom = 20.dp),
            verticalAlignment = Alignment.Bottom,
            horizontalArrangement = Arrangement.spacedBy(18.dp),
        ) {
            CairnStones(1, 120.dp)
            Text(
                "1 pierre sur 3",
                style = MaterialTheme.typography.labelLarge,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        AuthTitle(
            "Où vont travailler vos agents ?",
            "Votre compte n’ouvre encore aucune installation. Il faut une machine : vos données restent dessus.",
            Modifier.padding(bottom = 18.dp),
            centered = false,
        )
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            FirstStep(
                "Installer Cairn sur une machine",
                "Linux x86-64 avec Docker et KVM. Une seule commande, à copier dans le navigateur.",
                CairnIcons.Terminal,
                advised = true,
            ) {
                openBrowser("claim")
            }
            FirstStep(
                "Relier une installation",
                "Avec le code donné par cairn claim",
                CairnIcons.Server,
            ) {
                openBrowser("claim")
            }
            FirstStep(
                "Rejoindre celle de quelqu’un",
                "Une fois invité à cette adresse e-mail, acceptez dans le navigateur",
                AuthIcons.Link,
            ) {
                openBrowser("?invitations")
            }
        }
        TextButton(
            onClick = { vm.perform { refreshInstallations() } },
            enabled = !state.busy,
            modifier = Modifier.align(Alignment.CenterHorizontally).padding(top = 6.dp),
        ) {
            Text("Actualiser")
        }
    }
}

@Composable
private fun FirstStep(
    title: String,
    text: String,
    icon: ImageVector,
    advised: Boolean = false,
    open: () -> Unit,
) {
    Surface(
        onClick = open,
        shape = RoundedCornerShape(22.dp),
        color =
            if (advised) MaterialTheme.colorScheme.primaryContainer
            else MaterialTheme.colorScheme.surface,
        contentColor = MaterialTheme.colorScheme.onSurface,
        border =
            BorderStroke(
                1.dp,
                if (advised) MaterialTheme.colorScheme.primary.copy(alpha = 0.4f)
                else MaterialTheme.colorScheme.outlineVariant,
            ),
    ) {
        Row(
            Modifier.fillMaxWidth().padding(14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(13.dp),
        ) {
            RowMark(icon)
            Column(Modifier.weight(1f)) {
                Text(
                    title,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    text,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            Icon(
                CairnIcons.Right,
                null,
                Modifier.size(18.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** The selected installation is offline, or it and the app no longer speak the same version. */
@Composable
internal fun UnavailableInstallationScreen(
    vm: CairnViewModel,
    state: Workspace,
    pushReenrollmentRequired: Boolean,
) {
    val updateRequired = state.installation?.updateRequired == true
    var connection by rememberSaveable { mutableStateOf(false) }
    AuthBackdrop {
        Box(Modifier.fillMaxSize().systemBarsPadding()) {
            Page {
                if (pushReenrollmentRequired) PushReenrollmentNotice()
                InstallationHeader(state, openConnection = { connection = true })
                ConnectionLostNotice(state.connectionLost)
                CairnStones(
                    0,
                    130.dp,
                    Modifier.align(Alignment.CenterHorizontally).padding(vertical = 8.dp),
                )
                AuthTitle(
                    if (updateRequired || state.protocolError != null) "Mise à jour requise"
                    else "Installation hors ligne",
                    state.protocolError
                        ?: if (updateRequired)
                            "Mettez à jour l’installation avant de l’utiliser avec cette app."
                        else
                            "Les exécutions continuent sur votre installation. Réessayez lorsqu’elle sera connectée.",
                )
                state.error?.let { ErrorNotice(it, vm::clearMessage) }
                MainAction("Actualiser", CairnIcons.Retry, !state.busy) {
                    vm.perform { refreshInstallations() }
                }
                InstallationSubdomain(state, vm::setInstallationSubdomain)
                PerformanceSettings(vm)
                SignOutRow(state.busy) { vm.perform { logout() } }
            }
        }
    }
    if (connection) ConnectionSheet(vm, state, close = { connection = false })
}
