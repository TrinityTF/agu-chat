package lol.agu.chat.ui

import android.annotation.SuppressLint
import android.graphics.Bitmap
import android.os.Message
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.delay
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.serialization.json.Json
import kotlin.coroutines.resume

/** A rumble.com video page (core: rumble::find::video_of checks it again). */
private val videoPage = Regex("""^https://(www\.)?rumble\.com/v[0-9a-z]+(-[^/?#]*)?\.html([?#].*)?$""", RegexOption.IGNORE_CASE)

/** The channel's live address, where the stream plays without the address changing (core: rumble::find::is_live_page). */
private val livePage = Regex("""^https://(www\.)?rumble\.com/(c|user)/[^/?#]+/live/?([?#].*)?$""", RegexOption.IGNORE_CASE)

/** What a page says its own address is (core: rumble::find::PAGE_ADDRESS_JS). */
private const val PAGE_ADDRESS_JS = "(function(){var l=document.querySelector('link[rel=canonical]');return l?String(l.href):'';})()"

private fun isVideo(url: String?) = url != null && videoPage.matches(url)

/**
 * Live Check on Rumble: a Rumble channel's own page, where the person opens the live stream. The app takes the address of the
 * video they opened (on /live, the address the page gives for itself) and closes the screen; nothing else in the page
 * is read and nothing is clicked. If Rumble shows a check it is the person's to answer.
 */
@SuppressLint("SetJavaScriptEnabled")
@Composable
fun FindStreamScreen(request: FindRequest, vm: ChatViewModel) {
    val ctx = LocalContext.current
    var progress by remember { mutableStateOf(0) }
    val web = remember(request.id) {
        fun opened(url: String?): Boolean {
            if (!isVideo(url)) return false
            vm.findAnswer(request, url)
            return true
        }
        WebView(ctx).apply {
            layoutParams = ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            settings.mediaPlaybackRequiresUserGesture = true
            settings.setSupportMultipleWindows(true)
            CookieManager.getInstance().setAcceptCookie(true)
            webViewClient = object : WebViewClient() {
                override fun shouldOverrideUrlLoading(view: WebView, r: WebResourceRequest): Boolean {
                    // app links (intent:, market:, rumble:) go nowhere; the video opens in the chat, not here
                    val s = r.url.scheme
                    if (s != "https" && s != "http" && s != "about") return true
                    return r.isForMainFrame && opened(r.url.toString())
                }

                override fun onPageStarted(view: WebView, url: String?, favicon: Bitmap?) { progress = 10; opened(url) }
                override fun onPageFinished(view: WebView, url: String?) { progress = 100 }
            }
            webChromeClient = object : android.webkit.WebChromeClient() {
                override fun onProgressChanged(view: WebView, newProgress: Int) { progress = newProgress }

                // a link that wants its own window opens here instead
                override fun onCreateWindow(view: WebView, isDialog: Boolean, isUserGesture: Boolean, resultMsg: Message): Boolean {
                    if (!isUserGesture) return false
                    val child = WebView(view.context)
                    child.webViewClient = object : WebViewClient() {
                        override fun shouldOverrideUrlLoading(v: WebView, r: WebResourceRequest): Boolean {
                            val u = r.url.toString()
                            view.post {
                                if (!opened(u) && r.url.scheme == "https") view.loadUrl(u)
                                child.destroy()
                            }
                            return true
                        }
                    }
                    (resultMsg.obj as WebView.WebViewTransport).webView = child
                    resultMsg.sendToTarget()
                    return true
                }
            }
        }
    }
    DisposableEffect(web) {
        onDispose {
            web.stopLoading()
            web.loadUrl("about:blank")
            web.destroy()
        }
    }
    BackHandler { if (web.canGoBack()) web.goBack() else vm.findAnswer(request, null) }
    LaunchedEffect(request.id) {
        web.loadUrl(request.url)
        // a page that changes its address without a navigation
        while (true) {
            delay(400)
            val u = web.url
            if (isVideo(u)) { vm.findAnswer(request, u); break }
            if (u != null && livePage.matches(u)) {
                val said = suspendCancellableCoroutine { c -> web.evaluateJavascript(PAGE_ADDRESS_JS) { if (c.isActive) c.resume(it) } }
                val video = runCatching { Json.decodeFromString<String>(said) }.getOrNull()
                if (isVideo(video)) { vm.findAnswer(request, video); break }
            }
        }
    }

    Column(Modifier.fillMaxSize().background(AguColors.Bg).statusBarsPadding().navigationBarsPadding().imePadding()) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(
                "×", color = AguColors.Text, fontSize = 26.sp,
                modifier = Modifier.clip(CircleShape).clickable { vm.findAnswer(request, null) }.padding(horizontal = 16.dp, vertical = 2.dp),
            )
            Column(Modifier.weight(1f)) {
                Text("Live Check", color = AguColors.Text, fontSize = 18.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
                Text("Open ${request.name}'s live stream to read its chat", color = AguColors.Muted, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        if (progress in 1..99) LinearProgressIndicator(progress = { progress / 100f }, modifier = Modifier.fillMaxWidth(), color = AguColors.Accent)
        Box(Modifier.weight(1f).fillMaxWidth()) { AndroidView(factory = { web }, modifier = Modifier.fillMaxSize()) }
    }
}
