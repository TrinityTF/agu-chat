package lol.agu.chat.ui

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.zIndex
import androidx.compose.foundation.pager.PageSize
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.foundation.interaction.DragInteraction
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.key
import androidx.compose.runtime.snapshots.SnapshotStateList
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.DropdownMenu
import androidx.compose.runtime.snapshotFlow
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import lol.agu.chat.R

@Composable
fun MainScreen(vm: ChatViewModel) {
    // null: closed, "": the list of sections, "accounts": straight to Accounts (a login prompt)
    var settings by rememberSaveable { mutableStateOf<String?>(null) }
    CompositionLocalProvider(LocalDisplay provides vm.display, LocalPreviews provides vm.previews) {
        Box(Modifier.fillMaxSize().background(AguColors.Bg)) {
            Chats(vm, onAccounts = { settings = "accounts" }, onSettings = { settings = "" })
            if (vm.mentionsOpen) MentionsScreen(vm)
            settings?.let { SettingsScreen(vm, start = it, onClose = { settings = null }) }
            vm.loginRequest?.let { LoginWebScreen(it, vm) }
            vm.findRequest?.let { key(it.id) { FindStreamScreen(it, vm) } }
        }
    }
}

/** Where the add-channel dialog puts the channel: a new tab, or merged into [tab]. [whisper] opens it on the whisper choice. */
private class AddTo(val tab: Tab?, val whisper: Boolean = false)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Chats(vm: ChatViewModel, onAccounts: () -> Unit, onSettings: () -> Unit) {
    val tabs = vm.tabs
    val pager = rememberPagerState { tabs.size }
    // search: the text typed per tab (only the open tab's search box shows); a wide screen can show two tabs side by side
    var searching by rememberSaveable { mutableStateOf(false) }
    val queries = remember { HashMap<String, String>() }
    var query by remember { mutableStateOf("") }
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    val ctx = LocalContext.current
    // moderation: what happened shows in the snackbar (the latest one replaces the one before)
    val mod = remember(vm) {
        ModController(vm, scope) { text -> scope.launch { snackbar.currentSnackbarData?.dismiss(); snackbar.showSnackbar(text) } }
    }
    LaunchedEffect(vm.notice) {
        val text = vm.notice ?: return@LaunchedEffect
        vm.notice = null
        scope.launch { snackbar.currentSnackbarData?.dismiss(); snackbar.showSnackbar(text) }
    }
    var modesFor by remember { mutableStateOf<List<ChannelRef>?>(null) }

    var adding by remember { mutableStateOf<AddTo?>(null) }
    var tabMenu by remember { mutableStateOf<Tab?>(null) }
    var renaming by remember { mutableStateOf<Tab?>(null) }
    var changing by remember { mutableStateOf<Tab?>(null) }
    var closingOthers by remember { mutableStateOf<Tab?>(null) }
    var menuRow by remember { mutableStateOf<Row?>(null) }
    // the reply thread over the chat
    var threadReq by remember { mutableStateOf<ThreadReq?>(null) }
    var replyTo by remember { mutableStateOf<Row?>(null) }
    // a name for the message box (a Super Chat's Reply puts @name there)
    var mention by remember { mutableStateOf<String?>(null) }

    val current = tabs.getOrNull(pager.currentPage)
    // the tabs shown next to the one you are on; moving to one of them puts the one you came from in its place
    val splitTabs = vm.splitIds.mapNotNull { id -> tabs.firstOrNull { it.id == id } }.filter { it.id != current?.id }
    var prevLeft by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(current?.id) {
        val cid = current?.id
        val prev = prevLeft
        if (cid != null && cid in vm.splitIds && prev != null && prev != cid && tabs.any { it.id == prev }) vm.swapSplit(cid, prev)
        prevLeft = cid
    }

    // Jump to a tab you just added (a tab a whisper opens stays in the background, and so do restored ones).
    val focus = vm.focusTab
    LaunchedEffect(focus) {
        val i = tabs.indexOfFirst { it.id == focus }
        if (focus != null && i >= 0) pager.animateScrollToPage(i)
        if (focus != null) vm.focusDone(focus)
    }
    // The first chat you open is the moment to ask for the notification permission (mentions while the app is closed).
    val askPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { }
    LaunchedEffect(vm.askNotifications) {
        if (vm.askNotifications) {
            vm.notificationsAsked()
            if (android.os.Build.VERSION.SDK_INT >= 33) runCatching { askPermission.launch(Manifest.permission.POST_NOTIFICATIONS) }
        }
    }
    // Each tab keeps its own draft; replying is per tab too. The tab you look at has seen its messages.
    LaunchedEffect(current?.id) { replyTo = null; vm.select(current?.id); query = queries[current?.id].orEmpty() }
    // A tapped mention: its tab comes forward (the list scrolls to the message itself)
    val jump = vm.jump
    LaunchedEffect(jump) {
        val i = tabs.indexOfFirst { it.id == jump?.vk }
        if (i >= 0 && i != pager.currentPage) pager.animateScrollToPage(i)
    }

    // a tap on a reply's "Replying to" line opens its thread, in the tab that line is in
    val openThread: (Row) -> Unit = { row ->
        val t = tabs.firstOrNull { it.id == current?.id && row.sk in it.sks } ?: tabs.firstOrNull { row.sk in it.sks }
        if (t != null) threadReq = threadOf(t.id, row, fromReplyLine = true)
    }
    CompositionLocalProvider(LocalMod provides mod, LocalThreadOpener provides openThread) {
    BoxWithConstraints(Modifier.fillMaxSize()) {
    val width: Dp = maxWidth
    val wide = width >= 840.dp
    Column(Modifier.fillMaxSize().statusBarsPadding().imePadding()) {
        TopBar(
            onSettings, vm.mentionsUnread, onBell = { vm.openMentions() },
            searching = searching, onSearch = {
                searching = !searching
                if (!searching) { current?.let { t -> queries[t.id] = ""; vm.search(t.id, "") }; query = "" }
            },
            // the split button is off on the phone for now (a split already open still has its ×)
            showSplit = false, split = splitTabs.isNotEmpty(),
            onSplit = {
                if (splitTabs.isNotEmpty()) vm.clearSplit()
                else {
                    val at = tabs.indexOfFirst { it.id == current?.id }
                    tabs.getOrNull(if (at + 1 < tabs.size) at + 1 else at - 1)?.let { vm.addSplit(it.id) }
                }
            },
            showMod = current != null && vm.canMod(current), modOn = current != null && vm.modMode[current.id] == true,
            onMod = { current?.let { t -> vm.setModMode(t, vm.modMode[t.id] != true) } },
            showModes = current != null && vm.modesChannels(current).isNotEmpty(),
            onModes = { current?.let { t -> modesFor = vm.modesChannels(t) } },
        )
        if (searching) SearchBar(
            query = query,
            onQuery = { q -> query = q; current?.let { t -> queries[t.id] = q; vm.search(t.id, q) } },
            onClose = { searching = false; current?.let { t -> queries[t.id] = ""; vm.search(t.id, "") }; query = "" },
        )
        TabStrip(
            tabs = tabs, selected = pager.currentPage, vm = vm,
            onSelect = { i -> scope.launch { pager.animateScrollToPage(i) } },
            onMenu = { tabMenu = it },
            onReorder = { id, to -> vm.reorderTab(id, to) }, onReordered = { vm.saveOrder() },
            onAdd = { adding = AddTo(null) },
        )
        if (tabs.isEmpty()) {
            Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    Text("Add a channel to start", color = AguColors.Muted, fontSize = 16.sp)
                    Box(
                        Modifier.size(56.dp).clip(CircleShape).background(AguColors.Brand).clickable { adding = AddTo(null) },
                        contentAlignment = Alignment.Center,
                    ) { Text("+", color = Color.White, fontSize = 30.sp) }
                    // like the desktop's empty tab: a whisper can be started from here too
                    Row(
                        Modifier.clip(RoundedCornerShape(22.dp)).background(AguColors.Surface2).clickable { adding = AddTo(null, whisper = true) }.padding(horizontal = 18.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        MailIcon(16)
                        Text("Whisper", color = AguColors.Text, fontSize = 15.sp)
                    }
                }
            }
        } else {
            val pane: @Composable (Tab) -> Unit = { tab ->
                Column(Modifier.fillMaxSize()) {
                    ChannelHeader(vm, tab)
                    Box(Modifier.weight(1f).fillMaxWidth()) {
                        ChatList(
                            vm, tab, jump?.takeIf { it.vk == tab.id }, onLongPress = { menuRow = it },
                            searching = searching && tab.id == current?.id && query.isNotBlank(),
                        )
                    }
                }
            }
            // a split pane: its tab's name with a close button over the chat
            val splitPane: @Composable (Tab, Modifier) -> Unit = { st, m ->
                Column(m) {
                    Row(Modifier.fillMaxWidth().height(32.dp).background(AguColors.Surface).padding(start = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                        for ((p, on) in tabMarks(vm, st)) PlatformLogo(p, 12.dp, Modifier.padding(end = 4.dp), tint = if (on) platformColor(p) else AguColors.Faint)
                        Text(st.title(full = true), color = AguColors.Muted, fontSize = 12.sp, maxLines = 1, modifier = Modifier.weight(1f))
                        Box(Modifier.size(32.dp).clip(CircleShape).clickable { vm.removeSplit(st.id) }, contentAlignment = Alignment.Center) {
                            Text("×", color = AguColors.Text, fontSize = 20.sp)
                        }
                    }
                    key(st.id) { Box(Modifier.weight(1f).fillMaxWidth()) { pane(st) } }
                }
            }
            val main: @Composable (Modifier) -> Unit = { m ->
                HorizontalPager(pager, m, key = { tabs.getOrNull(it)?.id ?: it }) { page ->
                    val tab = tabs.getOrNull(page)
                    if (tab != null) Box(Modifier.fillMaxSize()) { pane(tab) }
                }
            }
            // side by side on a wide screen, one under the other on a phone
            if (wide) Row(Modifier.weight(1f).fillMaxWidth()) {
                main(Modifier.weight(1f).fillMaxHeight())
                for (st in splitTabs) {
                    Box(Modifier.width(1.dp).fillMaxHeight().background(AguColors.Surface2))
                    splitPane(st, Modifier.weight(1f).fillMaxHeight())
                }
            } else Column(Modifier.weight(1f).fillMaxWidth()) {
                main(Modifier.weight(1f).fillMaxWidth())
                for (st in splitTabs) {
                    Box(Modifier.height(1.dp).fillMaxWidth().background(AguColors.Surface2))
                    splitPane(st, Modifier.weight(1f).fillMaxWidth())
                }
            }
            current?.let { tab ->
                key(tab.id) {
                    ComposerHost(
                        vm, tab, replyTo, onClearReply = { replyTo = null },
                        mention = mention, onMentionUsed = { mention = null },
                        snackbar = snackbar, onLogin = onAccounts, modifier = Modifier.navigationBarsPadding(),
                    )
                }
            }
        }
        SnackbarHost(snackbar)
    }
    }
    }

    adding?.let { a ->
        AddChannelDialog(vm, into = a.tab, mergeInto = current, startWhisper = a.whisper, onDismiss = { adding = null })
    }

    tabMenu?.let { tab ->
        ModalBottomSheet(onDismissRequest = { tabMenu = null }, containerColor = AguColors.Surface) {
            Column(Modifier.navigationBarsPadding().verticalScroll(rememberScrollState()).padding(bottom = 12.dp)) {
                Text(tab.title(full = true), color = AguColors.Muted, fontSize = 13.sp, maxLines = 1, modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp))
                SheetItem("Rename") { renaming = tab; tabMenu = null }
                SheetItem("Channels…") { changing = tab; tabMenu = null }
                if (!tab.whisperOnly) SheetItem("Reload emotes") { vm.reloadEmotes(tab); tabMenu = null }
                for (ch in tab.channels) if (!ch.isWhisper()) SheetItem("Stream link: ${ch.label()}") { vm.openStream(ch); tabMenu = null }
                if (!tab.whisperOnly) SheetItem("Live Check") { vm.liveCheck(tab); tabMenu = null }
                for (ch in tab.channels) if (vm.canFindStream(ch)) SheetItem("Choose stream: ${ch.label()}") { vm.chooseStream(ch.sk()); tabMenu = null }
                if (tab.channels.size > 1) for (ch in tab.channels) {
                    SheetItem("Remove ${ch.label()}") { vm.removeChannel(tab, ch); tabMenu = null }
                }
                val at = tabs.indexOfFirst { it.id == tab.id }
                if (at > 0) SheetItem("Move left") { vm.moveTab(tab, -1); tabMenu = null }
                if (at in 0 until tabs.lastIndex) SheetItem("Move right") { vm.moveTab(tab, 1); tabMenu = null }
                if (SPLIT_ON_PHONE && tabs.size > 1 && tab.id !in vm.splitIds && vm.splitIds.size < MAX_SPLIT) SheetItem("Open in split") {
                    vm.addSplit(tab.id)
                    if (tab.id == current?.id) { val at = tabs.indexOfFirst { it.id == tab.id }; val to = if (at + 1 < tabs.size) at + 1 else at - 1; if (to >= 0) scope.launch { pager.animateScrollToPage(to) } }
                    tabMenu = null
                }
                if (tab.id in vm.splitIds) SheetItem("Close split") { vm.removeSplit(tab.id); tabMenu = null }
                if (tabs.size > 1) SheetItem("Close other tabs", color = AguColors.Danger) { closingOthers = tab; tabMenu = null }
                SheetItem("Close tab", color = AguColors.Danger) { vm.closeTab(tab); tabMenu = null }
            }
        }
    }

    changing?.let { tab -> ChangeChannelsDialog(vm, tab, onDismiss = { changing = null }) }
    closingOthers?.let { keep ->
        CloseOthersDialog(keep, tabs.size - 1, onConfirm = { vm.closeOthers(keep); closingOthers = null }, onDismiss = { closingOthers = null })
    }

    renaming?.let { tab ->
        var name by remember { mutableStateOf(tab.name) }
        AlertDialog(
            onDismissRequest = { renaming = null },
            title = { Text("Rename tab") },
            text = {
                Box(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(AguColors.Surface2).padding(horizontal = 14.dp, vertical = 12.dp)) {
                    if (name.isEmpty()) Text(tab.title(full = true), color = AguColors.Muted, fontSize = 15.sp)
                    BasicTextField(
                        name, { name = it }, singleLine = true,
                        textStyle = TextStyle(color = AguColors.Text, fontSize = 15.sp),
                        cursorBrush = SolidColor(AguColors.Accent), modifier = Modifier.fillMaxWidth(),
                    )
                }
            },
            confirmButton = { TextButton(onClick = { vm.renameTab(tab, name); renaming = null }) { Text("Save", color = AguColors.Accent) } },
            dismissButton = { TextButton(onClick = { renaming = null }) { Text("Cancel", color = AguColors.Muted) } },
        )
    }

    menuRow?.let { row ->
        RowActionsSheet(
            mod, row,
            onReply = if ((row.kind == "msg" || row.kind == "notice") && !isWhisperSk(row.sk)) ({ replyTo = row; menuRow = null }) else null,
            onCopy = { copyText(ctx, row.plainText()); menuRow = null },
            onDismiss = { menuRow = null },
            commands = if (row.kind == "msg" && vm.settings.bool("commandsButton", true)) vm.settings.list("customCommands").filter { it.bool("inMenu") }.map { it.str("name") } else emptyList(),
            onCommand = { name ->
                val t = tabs.firstOrNull { it.id == current?.id && row.sk in it.sks } ?: tabs.firstOrNull { row.sk in it.sks }
                if (t != null) scope.launch {
                    val r = vm.runCommand(t.id, row, name)
                    r.toast?.let { snackbar.currentSnackbarData?.dismiss(); snackbar.showSnackbar(it) }
                }
                menuRow = null
            },
            onThread = if (canThread(row)) ({
                val t = tabs.firstOrNull { it.id == current?.id && row.sk in it.sks } ?: tabs.firstOrNull { row.sk in it.sks }
                if (t != null) threadReq = threadOf(t.id, row, fromReplyLine = false)
                menuRow = null
            }) else null,
        )
    }

    threadReq?.let { t -> ThreadSheet(vm, t, onDismiss = { threadReq = null }, onLogin = onAccounts) }

    ModDialogs(mod)
    mod.card?.let { req -> UserCardSheet(vm, mod, req, onDismiss = { mod.card = null }, onLogin = onAccounts) }
    modesFor?.let { list -> if (list.isNotEmpty()) ModesSheet(vm, list, onDismiss = { modesFor = null }) }
}

@Composable
private fun SheetItem(label: String, color: Color = AguColors.Text, onClick: () -> Unit) {
    Text(label, color = color, fontSize = 16.sp, modifier = Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 20.dp, vertical = 14.dp))
}

@Composable
internal fun TargetRow(label: String, platform: String?, reason: String?, selected: Boolean, enabled: Boolean, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(enabled = enabled, onClick = onClick).padding(horizontal = 20.dp, vertical = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Box(Modifier.size(18.dp)) {
            if (platform != null) PlatformMark(platform) else Text("All", color = AguColors.Muted, fontSize = 10.sp, fontWeight = FontWeight.Bold)
        }
        Text(label, color = if (enabled) AguColors.Text else AguColors.Muted, fontSize = 16.sp, modifier = Modifier.weight(1f), maxLines = 1)
        if (reason != null) Text(reason, color = AguColors.Muted, fontSize = 12.sp)
        else if (selected) Text("✓", color = AguColors.Accent, fontSize = 16.sp)
    }
}

private fun copyText(ctx: Context, text: String) {
    (ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("message", text))
}

@Composable
private fun TopBar(
    onSettings: () -> Unit, mentions: Int, onBell: () -> Unit,
    searching: Boolean = false, onSearch: () -> Unit = {},
    showSplit: Boolean = false, split: Boolean = false, onSplit: () -> Unit = {},
    showMod: Boolean = false, modOn: Boolean = false, onMod: () -> Unit = {},
    showModes: Boolean = false, onModes: () -> Unit = {},
) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(30.dp).clip(RoundedCornerShape(9.dp)).background(AguColors.Brand), contentAlignment = Alignment.Center) {
            // the launcher glyph (40 of its 108 units): drawn at 45dp its bubbles fill ~55% of the square, as on agu.lol/app
            Image(painterResource(R.drawable.ic_launcher_foreground), contentDescription = null, modifier = Modifier.requiredSize(45.dp))
        }
        Text("Agu Chat", color = AguColors.Text, fontSize = 19.sp, fontWeight = FontWeight.Bold, modifier = Modifier.padding(start = 10.dp).weight(1f))
        if (showModes) Box(Modifier.size(40.dp).clip(CircleShape).clickable(onClick = onModes), contentAlignment = Alignment.Center) { ModIcon("shield", AguColors.Text, 22) }
        // mod mode: the sword
        if (showMod) Box(
            Modifier.size(40.dp).clip(CircleShape).background(if (modOn) AguColors.Accent else Color.Transparent).clickable(onClick = onMod),
            contentAlignment = Alignment.Center,
        ) {
            Canvas(Modifier.size(22.dp)) {
                val c = if (modOn) Color.White else AguColors.Text
                val w = size.width
                val sw = w * 0.1f
                drawLine(c, Offset(w * 0.2f, w * 0.8f), Offset(w * 0.8f, w * 0.2f), strokeWidth = sw, cap = androidx.compose.ui.graphics.StrokeCap.Round)
                drawLine(c, Offset(w * 0.8f, w * 0.2f), Offset(w * 0.8f, w * 0.38f), strokeWidth = sw, cap = androidx.compose.ui.graphics.StrokeCap.Round)
                drawLine(c, Offset(w * 0.8f, w * 0.2f), Offset(w * 0.62f, w * 0.2f), strokeWidth = sw, cap = androidx.compose.ui.graphics.StrokeCap.Round)
                drawLine(c, Offset(w * 0.18f, w * 0.5f), Offset(w * 0.5f, w * 0.82f), strokeWidth = sw, cap = androidx.compose.ui.graphics.StrokeCap.Round)
                drawLine(c, Offset(w * 0.2f, w * 0.8f), Offset(w * 0.1f, w * 0.9f), strokeWidth = sw, cap = androidx.compose.ui.graphics.StrokeCap.Round)
            }
        }
        if (showSplit) Box(Modifier.size(40.dp).clip(CircleShape).clickable(onClick = onSplit), contentAlignment = Alignment.Center) {
            // two panes side by side
            Canvas(Modifier.size(22.dp)) {
                val c = if (split) AguColors.Accent else AguColors.Text
                val w = size.width
                drawRect(c, Offset(w * 0.06f, w * 0.18f), Size(w * 0.42f, w * 0.64f), style = androidx.compose.ui.graphics.drawscope.Stroke(width = w * 0.09f))
                drawRect(c, Offset(w * 0.52f, w * 0.18f), Size(w * 0.42f, w * 0.64f), style = androidx.compose.ui.graphics.drawscope.Stroke(width = w * 0.09f))
            }
        }
        Box(Modifier.size(40.dp).clip(CircleShape).clickable(onClick = onSearch), contentAlignment = Alignment.Center) {
            // a magnifier
            Canvas(Modifier.size(22.dp)) {
                val c = if (searching) AguColors.Accent else AguColors.Text
                val w = size.width
                drawCircle(c, radius = w * 0.28f, center = Offset(w * 0.42f, w * 0.42f), style = androidx.compose.ui.graphics.drawscope.Stroke(width = w * 0.1f))
                drawLine(c, Offset(w * 0.64f, w * 0.64f), Offset(w * 0.9f, w * 0.9f), strokeWidth = w * 0.11f, cap = androidx.compose.ui.graphics.StrokeCap.Round)
            }
        }
        Box(Modifier.size(40.dp).clip(CircleShape).clickable(onClick = onBell), contentAlignment = Alignment.Center) {
            val red = mentions > 0
            val c = if (red) MentionBell else AguColors.Text
            Canvas(Modifier.size(22.dp)) {
                val w = size.width
                val h = size.height
                val body = Path().apply {
                    moveTo(w * 0.5f, h * 0.08f)
                    cubicTo(w * 0.22f, h * 0.08f, w * 0.2f, h * 0.34f, w * 0.2f, h * 0.5f)
                    lineTo(w * 0.1f, h * 0.76f)
                    lineTo(w * 0.9f, h * 0.76f)
                    lineTo(w * 0.8f, h * 0.5f)
                    cubicTo(w * 0.8f, h * 0.34f, w * 0.78f, h * 0.08f, w * 0.5f, h * 0.08f)
                    close()
                }
                drawPath(body, c)
                drawCircle(c, radius = w * 0.11f, center = Offset(w * 0.5f, h * 0.88f))
            }
            if (red) {
                Box(
                    Modifier.align(Alignment.TopEnd).offset(x = 2.dp, y = (-1).dp).height(17.dp).clip(RoundedCornerShape(9.dp)).background(MentionBell)
                        .padding(horizontal = 5.dp),
                    contentAlignment = Alignment.Center,
                ) { Text(if (mentions > 99) "99+" else mentions.toString(), color = Color.White, fontSize = 10.sp, fontWeight = FontWeight.Bold, lineHeight = 10.sp) }
            }
        }
        Box(Modifier.size(40.dp).clip(CircleShape).clickable(onClick = onSettings), contentAlignment = Alignment.Center) {
            // a gear: a ring with eight teeth
            Canvas(Modifier.size(22.dp)) {
                val c = AguColors.Text
                val w = size.width
                val mid = Offset(w / 2, w / 2)
                drawCircle(c, radius = w * 0.24f, center = mid, style = androidx.compose.ui.graphics.drawscope.Stroke(width = w * 0.11f))
                for (k in 0 until 8) {
                    val a = Math.toRadians(k * 45.0)
                    val dx = Math.cos(a).toFloat()
                    val dy = Math.sin(a).toFloat()
                    drawLine(c, Offset(mid.x + dx * w * 0.32f, mid.y + dy * w * 0.32f), Offset(mid.x + dx * w * 0.46f, mid.y + dy * w * 0.46f), strokeWidth = w * 0.14f, cap = androidx.compose.ui.graphics.StrokeCap.Round)
                }
            }
        }
    }
}

/** Search a tab: words that must all appear, and `from:name` for one person's messages. */
@Composable
private fun SearchBar(query: String, onQuery: (String) -> Unit, onClose: () -> Unit) {
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
    Row(Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 4.dp).clip(RoundedCornerShape(22.dp)).background(AguColors.Surface2).padding(start = 16.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.weight(1f).padding(vertical = 10.dp)) {
            if (query.isEmpty()) Text("Search messages, from:name", color = AguColors.Muted, fontSize = 15.sp)
            BasicTextField(
                query, onQuery, singleLine = true,
                textStyle = TextStyle(color = AguColors.Text, fontSize = 15.sp),
                cursorBrush = SolidColor(AguColors.Accent),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                keyboardActions = KeyboardActions(onSearch = {}),
                modifier = Modifier.fillMaxWidth().focusRequester(focus),
            )
        }
        Text("×", color = AguColors.Text, fontSize = 22.sp, modifier = Modifier.clip(CircleShape).clickable(onClick = onClose).padding(horizontal = 14.dp))
    }
}

/** Splits are off on the phone for now: no button and no "Open in split". */
private const val SPLIT_ON_PHONE = false

private val MentionBell = Color(0xFFEF4444)
private val LiveGreen = Color(0xFF22C55E)

/** The dot of a tab: red for a mention or highlight, green while a channel is live, grey for new messages. The tab you are on has seen its messages, so only live shows. */
private fun tabDot(selected: Boolean, unread: Dot?, live: Boolean): Dot? = when {
    selected -> if (live) Dot.Live else null
    unread == Dot.Highlight -> Dot.Highlight
    live -> Dot.Live
    unread == Dot.Message -> Dot.Message
    else -> null
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun TabStrip(
    tabs: List<Tab>, selected: Int, vm: ChatViewModel, onSelect: (Int) -> Unit, onMenu: (Tab) -> Unit, onAdd: () -> Unit,
    onReorder: (String, Int) -> Unit = { _, _ -> }, onReordered: () -> Unit = {},
) {
    val haptic = androidx.compose.ui.platform.LocalHapticFeedback.current
    // where each tab sits in the strip (left edge, width), for the drag; the dragged tab follows the finger
    val spans = remember { HashMap<String, Pair<Float, Float>>() }
    var dragId by remember { mutableStateOf<String?>(null) }
    var dragTo by remember { mutableStateOf(0f) }
    val scroll = rememberScrollState()
    val density = androidx.compose.ui.platform.LocalDensity.current.density
    // the tab you pick comes into view
    val selId = tabs.getOrNull(selected)?.id
    LaunchedEffect(selId, tabs.size) {
        delay(50)
        val (l, w) = spans[selId ?: return@LaunchedEffect] ?: return@LaunchedEffect
        val view = scroll.viewportSize.toFloat()
        val pad = 6.dp.value * density
        if (l - pad < scroll.value) scroll.animateScrollTo((l - pad).toInt().coerceAtLeast(0))
        else if (l + w + pad > scroll.value + view) scroll.animateScrollTo((l + w + pad - view).toInt())
    }
    val overflow = scroll.maxValue in 1 until Int.MAX_VALUE
    var allOpen by remember { mutableStateOf(false) }
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
    Row(Modifier.weight(1f, fill = false).horizontalScroll(scroll).padding(start = 6.dp)) {
        tabs.forEachIndexed { i, tab ->
            val sel = i == selected
            val live = tab.sks.any { vm.conns[it]?.live == true }
            val dot = tabDot(sel, vm.unread[tab.id], live)
            val dragging = dragId == tab.id
            Column(
                Modifier
                    .onPlaced { spans[tab.id] = it.positionInParent().x to it.size.width.toFloat() }
                    .zIndex(if (dragging) 1f else 0f)
                    .graphicsLayer {
                        if (dragging) {
                            translationX = dragTo - (spans[tab.id]?.first ?: 0f)
                            alpha = 0.85f
                        }
                    }
                    .clickable { onSelect(tabs.indexOfFirst { t -> t.id == tab.id }) }
                    // a long press that moves drags the tab to a new place; one that stays still opens the tab's menu
                    .pointerInput(tab.id) {
                        var grab = 0f
                        var moved = 0f
                        detectDragGesturesAfterLongPress(
                            onDragStart = { at ->
                                grab = at.x
                                moved = 0f
                                dragId = tab.id
                                dragTo = spans[tab.id]?.first ?: 0f
                                haptic.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.LongPress)
                            },
                            onDrag = { change, amount ->
                                change.consume()
                                moved += kotlin.math.abs(amount.x)
                                dragTo += amount.x
                                val centre = dragTo + (spans[tab.id]?.second ?: 0f) / 2
                                val over = tabs.indexOfFirst { t -> spans[t.id]?.let { (l, w) -> centre >= l && centre < l + w } == true }
                                if (over >= 0 && tabs[over].id != tab.id) onReorder(tab.id, over)
                            },
                            onDragEnd = {
                                val still = moved < 12f
                                dragId = null
                                if (still) onMenu(tab) else onReordered()
                            },
                            onDragCancel = { dragId = null; onReordered() },
                        )
                    }
                    .padding(horizontal = 6.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Row(
                    Modifier.height(42.dp).drawBehind {
                        if (sel) drawRect(AguColors.Accent, Offset(0f, size.height - 2.dp.toPx()), Size(size.width, 2.dp.toPx()))
                    }.padding(horizontal = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (dot != null) {
                        Box(
                            Modifier.padding(end = 6.dp).size(8.dp).clip(CircleShape).background(
                                when (dot) { Dot.Highlight -> MentionBell; Dot.Live -> LiveGreen; Dot.Message -> AguColors.Muted },
                            ),
                        )
                    }
                    if (tab.whisperOnly) MailIcon(13, modifier = Modifier.padding(end = 3.dp))
                    else for ((p, on) in tabMarks(vm, tab)) PlatformLogo(p, 11.dp, Modifier.padding(end = 3.dp), tint = if (on) platformColor(p) else AguColors.Faint)
                    Text(
                        tab.title(), color = if (sel) AguColors.Text else AguColors.Muted, fontSize = 14.sp,
                        fontWeight = if (sel) FontWeight.SemiBold else FontWeight.Normal, modifier = Modifier.padding(start = 4.dp),
                    )
                }
            }
        }
    }
        // more tabs than fit: the arrow at the right edge lists them all (a dot when one you can't see has news)
        if (overflow) Box {
            val hidden = tabs.withIndex().filter { (i, t) ->
                val (l, w) = spans[t.id] ?: return@filter false
                i != selected && (l < scroll.value || l + w > scroll.value + scroll.viewportSize)
            }
            val mark = hidden.mapNotNull { (i, t) -> tabDot(i == selected, vm.unread[t.id], t.sks.any { vm.conns[it]?.live == true }) }.maxByOrNull { it.ordinal }
            Box(Modifier.size(40.dp, 42.dp).clip(CircleShape).clickable { allOpen = true }, contentAlignment = Alignment.Center) {
                Chevron(up = allOpen, color = AguColors.Text, sizeDp = 20)
                if (mark != null) Box(
                    Modifier.align(Alignment.TopEnd).padding(top = 9.dp, end = 8.dp).size(7.dp).clip(CircleShape)
                        .background(when (mark) { Dot.Highlight -> MentionBell; Dot.Live -> LiveGreen; Dot.Message -> AguColors.Muted }),
                )
            }
            DropdownMenu(expanded = allOpen, onDismissRequest = { allOpen = false }, containerColor = AguColors.Surface) {
                tabs.forEachIndexed { i, tab ->
                    val sel = i == selected
                    val dot = tabDot(sel, vm.unread[tab.id], tab.sks.any { vm.conns[it]?.live == true })
                    DropdownMenuItem(
                        text = {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                if (tab.whisperOnly) MailIcon(13, modifier = Modifier.padding(end = 3.dp))
                                else for ((p, on) in tabMarks(vm, tab)) PlatformLogo(p, 12.dp, Modifier.padding(end = 4.dp), tint = if (on) platformColor(p) else AguColors.Faint)
                                Text(
                                    tab.title(full = true), color = if (sel) AguColors.Text else AguColors.Muted, fontSize = 15.sp, maxLines = 1,
                                    fontWeight = if (sel) FontWeight.SemiBold else FontWeight.Normal, modifier = Modifier.padding(start = 4.dp).weight(1f, fill = false),
                                )
                                if (dot != null) Box(
                                    Modifier.padding(start = 8.dp).size(8.dp).clip(CircleShape)
                                        .background(when (dot) { Dot.Highlight -> MentionBell; Dot.Live -> LiveGreen; Dot.Message -> AguColors.Muted }),
                                )
                            }
                        },
                        onClick = { allOpen = false; onSelect(i) },
                    )
                }
            }
        }
        Box(Modifier.height(42.dp).size(42.dp).clip(CircleShape).clickable(onClick = onAdd), contentAlignment = Alignment.Center) {
            Text("+", color = AguColors.Text, fontSize = 22.sp)
        }
    }
}

/**
 * The channels of a tab that are not connected, over its chat. A tap (or the arrow) folds it to one line and back,
 * for every tab, and stays that way; × closes it for this tab until what it says changes.
 */
@Composable
private fun StatusBar(vm: ChatViewModel, tab: Tab, lines: List<Pair<String, String?>>) {
    if (lines.isEmpty()) return
    val said = lines.joinToString(" | ") { it.first }
    if (vm.statusClosed[tab.id] == said) return
    val folded = vm.statusFolded
    Row(
        Modifier.fillMaxWidth().background(AguColors.Surface).clickable { vm.foldStatus(!folded) }.padding(start = 14.dp),
        verticalAlignment = if (folded) Alignment.CenterVertically else Alignment.Top,
    ) {
        Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
            if (folded) Text(foldedStatus(lines), color = AguColors.Muted, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
            else for ((label, detail) in lines) {
                Text(label, color = AguColors.Muted, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
                // a detail that repeats the state ("Connecting…" twice, "Offline" then "Not live") says nothing new
                val d = detail?.trim().orEmpty()
                val state = label.substringAfter(": ")
                if (d.isNotEmpty() && !d.equals(state, true) && !(state == "Offline" && d.equals("Not live", true))) Text(d, color = AguColors.Muted, fontSize = 12.sp)
            }
        }
        // a channel that only waits for a stream can be looked at now (Rumble's own bar is below)
        if (tab.channels.none { vm.needsFindStream(it) }) Box(Modifier.height(36.dp).clip(RoundedCornerShape(8.dp)).clickable { vm.liveCheck(tab) }.padding(horizontal = 8.dp), contentAlignment = Alignment.Center) {
            Text("Live Check", color = AguColors.Text, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
        }
        Box(Modifier.size(36.dp).clip(CircleShape).clickable { vm.foldStatus(!folded) }, contentAlignment = Alignment.Center) {
            Chevron(up = !folded, color = AguColors.Muted, sizeDp = 16)
        }
        Box(Modifier.size(36.dp).clip(CircleShape).clickable { vm.statusClosed[tab.id] = said }, contentAlignment = Alignment.Center) {
            Text("×", color = AguColors.Muted, fontSize = 20.sp)
        }
    }
}

/** Live Check for a tab with a Rumble channel that waits for the person to open its live stream. It stays when the status bar is folded or closed. */
@Composable
private fun FindStreamBar(name: String?, detail: String?, onClick: () -> Unit) {
    // what went wrong with the last pick (it ended, another channel's video); the general reason is in the status bar
    val why = detail?.takeIf { it.isNotBlank() && !it.startsWith("Rumble doesn't let apps") }
    Row(Modifier.fillMaxWidth().background(AguColors.Surface).clickable(onClick = onClick).padding(horizontal = 14.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
        PlatformLogo("rumble", 14.dp)
        Column(Modifier.padding(start = 10.dp)) {
            Text(if (name == null) "Live Check" else "Live Check: $name", color = AguColors.Text, fontSize = 14.sp, fontWeight = FontWeight.SemiBold)
            if (why != null) Text(why, color = AguColors.Muted, fontSize = 12.sp)
        }
    }
}

/** A small chevron, pointing down or [up]. */
@Composable
private fun Chevron(up: Boolean, color: Color, sizeDp: Int) {
    Canvas(Modifier.size(sizeDp.dp)) {
        val w = size.width
        val (y1, y2) = if (up) w * 0.64f to w * 0.36f else w * 0.36f to w * 0.64f
        val p = Path().apply { moveTo(w * 0.22f, y1); lineTo(w * 0.5f, y2); lineTo(w * 0.78f, y1) }
        drawPath(p, color, style = androidx.compose.ui.graphics.drawscope.Stroke(width = w * 0.12f, cap = androidx.compose.ui.graphics.StrokeCap.Round, join = androidx.compose.ui.graphics.StrokeJoin.Round))
    }
}

/** The bar on one line: "Offline: YouTube, Rumble, X", grouped by what each channel says. */
private fun foldedStatus(lines: List<Pair<String, String?>>): String {
    val groups = LinkedHashMap<String, MutableList<String>>()
    for ((label, _) in lines) {
        val at = label.indexOf(": ")
        if (at < 0) return lines.joinToString(" · ") { it.first }
        groups.getOrPut(label.substring(at + 2).removeSuffix("…")) { mutableListOf() } += label.substring(0, at)
    }
    return groups.entries.joinToString(" · ") { (state, who) -> "$state: ${who.joinToString(", ")}" }
}

/** A tab's platforms with whether each is connected: in colour only when every channel of that platform is (the desktop's rule). */
private fun tabMarks(vm: ChatViewModel, tab: Tab): List<Pair<String, Boolean>> =
    tab.channels.filter { !it.isWhisper() }.groupBy { it.platform }.map { (p, chs) -> p to chs.all { vm.conns[it.sk()]?.state == "open" } }

@Composable
private fun ChatList(vm: ChatViewModel, tab: Tab, jump: Jump?, onLongPress: (Row) -> Unit, searching: Boolean = false, onReplyNotice: ((Row) -> Unit)? = null) {
    val rows = vm.rowsFor(tab.id)
    val state = rememberLazyListState()
    val scope = rememberCoroutineScope()
    // "At the bottom" is judged from the previous layout, so a freshly appended row does not unstick us.
    val atBottom by remember { derivedStateOf { !state.canScrollForward } }
    // how many lines there were when you scrolled up (the pill counts what came since)
    var pausedAt by remember { mutableStateOf<Int?>(null) }
    // Stuck to the bottom until you scroll up; late-loading pictures and cards then keep it at the bottom.
    var stuck by remember { mutableStateOf(true) }
    // Like DankChat: only a finger on the list unsticks it, at once, so a new line never pulls it back down mid-drag;
    // where that drag (and its fling) ends decides whether it sticks again. The list's own scrolls never unstick it.
    var dragged by remember { mutableStateOf(false) }
    LaunchedEffect(state) {
        state.interactionSource.interactions.collect { if (it is DragInteraction.Start) { dragged = true; stuck = false } }
    }
    LaunchedEffect(state) {
        snapshotFlow { state.isScrollInProgress }.collect { moving ->
            if (!moving && dragged) {
                dragged = false
                stuck = !state.canScrollForward
            }
        }
    }
    LaunchedEffect(stuck) { pausedAt = if (stuck) null else rows.count { it.kind != "day" } }
    var flashKey by remember { mutableStateOf<String?>(null) }
    val merged = tab.channels.size > 1

    LaunchedEffect(state) {
        // the newest line (a full list drops one at the top for each new one, so the count alone stays put), whether
        // there is more below, and the last row's size (a picture that loaded late)
        snapshotFlow { listOf(rows.lastOrNull()?.key, state.canScrollForward, state.layoutInfo.visibleItemsInfo.lastOrNull()?.let { it.offset + it.size }) }.collect {
            if (stuck && !dragged && rows.isNotEmpty() && state.canScrollForward) {
                state.scrollToItem(rows.lastIndex)
                state.scrollBy(100000f)
            }
        }
    }
    // A tapped mention: scroll to its message and mark it for a moment
    LaunchedEffect(jump) {
        if (jump == null) return@LaunchedEffect
        val i = rows.indexOfFirst { it.key == jump.key }
        if (i >= 0) {
            state.scrollToItem((i - 2).coerceAtLeast(0))
            flashKey = jump.key
            vm.jumpDone(jump)
            delay(1800)
            flashKey = null
        } else vm.jumpDone(jump)
    }

    val modOn = vm.modMode[tab.id] == true && LocalDisplay.current.showModButtons
    CompositionLocalProvider(LocalModTab provides tab, LocalModMode provides modOn) {
    Column(Modifier.fillMaxSize()) {
        // the hype train bars (a tap opens one's details, drawn over the list below)
        var hypeOpen by remember { mutableStateOf<String?>(null) }
        HypeBars(tab, vm.hype, setOfNotNull(hypeOpen)) { sk -> hypeOpen = if (hypeOpen == sk) null else sk }
        PinnedBars(tab, vm, LocalMod.current)
        // channels that are not connected say so (named by platform when several are merged)
        val lines = tab.channels.mapNotNull { ch ->
            val conn = vm.conns[ch.sk()] ?: return@mapNotNull null
            if (conn.state == "open") return@mapNotNull null
            val label = when (conn.state) {
                "connecting" -> "Connecting…"
                "offline" -> "Offline"
                "error" -> "Connection error"
                "unavailable" -> "Unavailable"
                else -> conn.state
            }
            Triple(if (merged) "${if (ch.isWhisper()) "Whisper" else platformLabel(ch.platform)}: $label" else label, conn.detail, ch.sk())
        }
        StatusBar(vm, tab, lines.map { (label, detail, _) -> label to detail })
        for (ch in tab.channels) if (vm.needsFindStream(ch)) FindStreamBar(if (tab.channels.count { vm.needsFindStream(it) } > 1) ch.label() else null, vm.conns[ch.sk()]?.detail) { vm.liveCheck(tab, ch.sk()) }
    Box(Modifier.weight(1f).fillMaxWidth()) {
        LazyColumn(Modifier.fillMaxSize(), state) {
            items(rows, key = { it.key }) { row ->
                MessageRow(row, onLongPress, showMark = merged && LocalDisplay.current.showPlatformMarks, flash = row.key == flashKey, onReplyNotice = onReplyNotice)
            }
        }
        run {
            val bars = tab.channels.count { !it.isWhisper() && vm.hype.containsKey(it.sk()) }
            // the details sit under the bars (the bars are 52 dp each, 6 dp apart, 6 dp from the top) and over the messages: the box starts above the list by that much
            if (bars > 0) HypeDetails(tab, vm.hype, setOfNotNull(hypeOpen), 0, Modifier.align(Alignment.TopCenter))
        }
        if (!stuck && !atBottom && rows.isNotEmpty()) {
            val more = pausedAt?.let { was -> (rows.count { it.kind != "day" } - was).coerceAtLeast(0) } ?: 0
            Text(
                "${if (searching) "Newest matches" else "More messages below"}${if (more > 0) " (${if (more > 999) "999+" else more})" else ""}", color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.SemiBold,
                modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = 12.dp)
                    .clip(RoundedCornerShape(50)).background(AguColors.Accent)
                    .clickable { stuck = true; scope.launch { state.scrollToItem(rows.lastIndex); state.scrollBy(100000f) } }
                    .padding(horizontal = 16.dp, vertical = 8.dp),
            )
        }
    }
    }
    }
}

/**
 * Add channels from the "+" button: one or several, from any platforms, into a new tab or merged into the tab you are
 * on ([mergeInto]; [into] starts it on that choice). The channels are [ChannelRows]: a platform logo and a name per
 * row, "+" for the next. Whisper (a platform choice too) opens a Twitch whisper conversation with that username
 * ([startWhisper] starts on it).
 */
@Composable
private fun AddChannelDialog(vm: ChatViewModel, into: Tab?, mergeInto: Tab?, startWhisper: Boolean, onDismiss: () -> Unit) {
    val rows = remember { mutableStateListOf(DraftRow(if (startWhisper) "whisper" else "twitch", focus = true)) }
    var merge by rememberSaveable { mutableStateOf(into != null) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val dest = into ?: mergeInto
    val filled = rows.filter { it.name.isNotBlank() }
    val whisperOnly = rows.all { it.platform == "whisper" }

    fun submit() {
        if (busy) return
        val refs = draftRefs(vm, rows) { error = it } ?: return
        if (refs.isEmpty()) { error = vm.emptyChannelText(rows.first().platform); return }
        if (refs.any { it.isWhisper() } && refs.any { !it.isWhisper() }) { error = "A whisper can't share a split with channels."; return }
        busy = true; error = null
        scope.launch {
            val err = if (merge && dest != null) vm.setChannels(dest, (dest.channels + refs).distinctBy { it.sk() }) else vm.addTabWith(refs)
            busy = false
            if (err == null) onDismiss() else error = err
        }
    }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (whisperOnly && rows.size == 1) "Whisper someone" else if (filled.size > 1) "Add channels" else "Add channel") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp), modifier = Modifier.verticalScroll(rememberScrollState())) {
                if (dest != null) Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    val colors = FilterChipDefaults.filterChipColors(selectedContainerColor = AguColors.Surface2, selectedLabelColor = AguColors.Text)
                    FilterChip(selected = !merge, onClick = { merge = false }, label = { Text("New tab") }, colors = colors)
                    FilterChip(selected = merge, onClick = { merge = true }, label = { Text("Merge into ${dest.title()}", maxLines = 1) }, colors = colors)
                }
                ChannelRows(rows, onEdit = { error = null }, onDone = ::submit)
                if (rows.any { it.platform == "whisper" }) Text(WHISPER_HINT, color = AguColors.Muted, fontSize = 12.sp)
                error?.let { Text(it, color = AguColors.Danger, fontSize = 13.sp) }
            }
        },
        confirmButton = {
            TextButton(onClick = ::submit, enabled = !busy && filled.isNotEmpty()) {
                Text(if (busy) "Adding…" else if (whisperOnly && filled.size == 1) "Open" else "Add", color = AguColors.Accent)
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel", color = AguColors.Muted) } },
    )
}

/** One line of [ChannelRows]: the platform (picked by its logo) and the channel name; [focus] puts the cursor in it. */
internal class DraftRow(platform: String, val focus: Boolean = false) {
    var platform by mutableStateOf(platform)
    var name by mutableStateOf("")
}

/** The rows' channels; null (with [onError] told why) when a filled row is not a channel. Empty rows are skipped. */
internal fun draftRefs(vm: ChatViewModel, rows: List<DraftRow>, onError: (String) -> Unit): List<ChannelRef>? {
    val out = mutableListOf<ChannelRef>()
    for (r in rows) {
        if (r.name.isBlank()) continue
        val ref = vm.draftRef(r.platform, r.name) ?: run { onError(vm.emptyChannelText(r.platform)); return null }
        if (out.none { it.sk() == ref.sk() }) out += ref
    }
    return out
}

/**
 * The channels to add, one row each: the platform's logo (a tap picks another), the name box, and "+" on the last
 * row for the next one (it starts on the same platform, with the cursor in it); the rows above it get "✕".
 */
@Composable
internal fun ChannelRows(rows: SnapshotStateList<DraftRow>, onEdit: () -> Unit, onDone: () -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        rows.forEachIndexed { i, r ->
            key(r) {
                val focus = remember { FocusRequester() }
                LaunchedEffect(Unit) { if (r.focus) runCatching { focus.requestFocus() } }
                val last = i == rows.lastIndex
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    PlatformPicker(r.platform) { r.platform = it; onEdit() }
                    Box(Modifier.weight(1f).height(48.dp).clip(RoundedCornerShape(12.dp)).background(AguColors.Surface2).padding(horizontal = 14.dp), contentAlignment = Alignment.CenterStart) {
                        if (r.name.isEmpty()) Text(if (r.platform == "whisper") "username" else "Channel name", color = AguColors.Muted, fontSize = 15.sp)
                        BasicTextField(
                            r.name, { r.name = it; onEdit() }, singleLine = true,
                            textStyle = TextStyle(color = AguColors.Text, fontSize = 15.sp),
                            cursorBrush = SolidColor(AguColors.Accent),
                            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                            keyboardActions = KeyboardActions(onDone = { onDone() }),
                            modifier = Modifier.fillMaxWidth().focusRequester(focus),
                        )
                    }
                    Box(
                        Modifier.size(48.dp).clip(CircleShape).background(if (last) AguColors.Surface2 else Color.Transparent)
                            .clickable { if (last) rows.add(DraftRow(r.platform, focus = true)) else rows.remove(r); onEdit() },
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(if (last) "+" else "✕", color = if (last) AguColors.Text else AguColors.Muted, fontSize = if (last) 22.sp else 16.sp)
                    }
                }
            }
        }
    }
}

/** The platform of a row as its logo; a tap lists the platforms (and Whisper) to pick from. */
@Composable
private fun PlatformPicker(platform: String, onPick: (String) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        Row(
            Modifier.height(48.dp).clip(RoundedCornerShape(12.dp)).background(AguColors.Surface2).clickable { open = true }.padding(horizontal = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (platform == "whisper") MailIcon(18) else PlatformLogo(platform, 18.dp)
            Text("▾", color = AguColors.Muted, fontSize = 12.sp, modifier = Modifier.padding(start = 4.dp))
        }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }, containerColor = AguColors.Surface) {
            for (p in platforms) DropdownMenuItem(
                text = { Text(platformLabel(p), color = AguColors.Text) },
                leadingIcon = { PlatformLogo(p, 16.dp) },
                onClick = { onPick(p); open = false },
            )
            DropdownMenuItem(text = { Text("Whisper", color = AguColors.Text) }, leadingIcon = { MailIcon(16) }, onClick = { onPick("whisper"); open = false })
        }
    }
}

/**
 * The tab's channels (the desktop's "Change channel(s)"): the ones it holds, each removable, and [ChannelRows] below
 * to add more; Apply makes the tab show exactly that list (it keeps its place and name).
 */
@Composable
private fun ChangeChannelsDialog(vm: ChatViewModel, tab: Tab, onDismiss: () -> Unit) {
    var list by remember { mutableStateOf(tab.channels) }
    val rows = remember { mutableStateListOf(DraftRow(tab.channels.lastOrNull()?.let { if (it.isWhisper()) "whisper" else it.platform } ?: "twitch")) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    fun apply() {
        if (busy) return
        val refs = draftRefs(vm, rows) { error = it } ?: return
        busy = true; error = null
        scope.launch {
            val err = vm.setChannels(tab, (list + refs).distinctBy { it.sk() })
            busy = false
            if (err == null) onDismiss() else error = err
        }
    }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Channels") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.verticalScroll(rememberScrollState())) {
                for (ch in list) Row(
                    Modifier.fillMaxWidth().clip(RoundedCornerShape(10.dp)).background(AguColors.Surface2).padding(start = 12.dp, top = 2.dp, bottom = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (ch.isWhisper()) MailIcon(14) else PlatformLogo(ch.platform, 14.dp)
                    Text(ch.label(), color = AguColors.Text, fontSize = 15.sp, maxLines = 1, modifier = Modifier.weight(1f).padding(start = 10.dp))
                    Text("✕", color = AguColors.Muted, fontSize = 16.sp, modifier = Modifier.clip(CircleShape).clickable { list = list - ch; error = null }.padding(horizontal = 14.dp, vertical = 10.dp))
                }
                Text("Add channels", color = AguColors.Muted, fontSize = 13.sp, modifier = Modifier.padding(top = 4.dp))
                ChannelRows(rows, onEdit = { error = null }, onDone = ::apply)
                error?.let { Text(it, color = AguColors.Danger, fontSize = 13.sp) }
            }
        },
        confirmButton = {
            TextButton(enabled = !busy && (list.isNotEmpty() || rows.any { it.name.isNotBlank() }), onClick = ::apply) {
                Text(if (busy) "Applying…" else "Apply", color = AguColors.Accent)
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel", color = AguColors.Muted) } },
    )
}

/** "Close other tabs" asks first, like the desktop: the others go with their channels. */
@Composable
private fun CloseOthersDialog(keep: Tab, count: Int, onConfirm: () -> Unit, onDismiss: () -> Unit) {
    val label = "Close $count other tab${if (count == 1) "" else "s"}"
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(label) },
        text = { Text("Every tab except ${keep.title()} is closed, with its channels.", color = AguColors.Muted) },
        confirmButton = { TextButton(onClick = onConfirm) { Text(label, color = AguColors.Danger) } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel", color = AguColors.Muted) } },
    )
}

/**
 * Why the box is read-only, worded like the desktop's: logged out says to log in (the core's text points at Settings,
 * and the Log in button sits right beside it), otherwise the core's reason, else connecting / offline / read-only.
 */
internal fun readOnlyText(conn: Conn?, platform: String?): String? {
    if (conn == null || conn.canSend != false) return null
    val reason = conn.readOnlyReason?.replace(" in Settings", "")?.takeIf { it.isNotBlank() }
    return when {
        conn.loggedOut == true -> reason?.takeIf { it.contains("again", true) || it.contains("expired", true) } ?: "Log in to send messages"
        reason != null -> reason
        conn.state == "connecting" -> "Connecting..."
        conn.live == false && platform != "twitch" && platform != "kick" -> "Offline"
        else -> "Chat is read-only"
    }
}
