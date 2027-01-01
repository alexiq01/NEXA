package iq.yassin.nexastudio

import android.app.Activity
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.view.Gravity
import android.view.ViewGroup
import android.webkit.JavascriptInterface
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import android.widget.ImageView
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayInputStream

/**
 * NEXA Studio Android: the full Studio IDE (Monaco + the real NEXA VM
 * compiled to WebAssembly) bundled in APK assets and served offline to a
 * WebView under https://nexastudio.local/. No network permission: the app
 * is fully offline. Files persist in WebView DOM storage (localStorage),
 * import/export go through the Storage Access Framework.
 */
class MainActivity : Activity() {
    private lateinit var webView: WebView
    private var pendingSaveId: String? = null
    private var pendingSaveContent: String = ""
    private var pendingOpenId: String? = null
    private var fileChooserCallback: android.webkit.ValueCallback<Array<Uri>>? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.statusBarColor = Color.parseColor("#0b0e1a")
        window.navigationBarColor = Color.parseColor("#0b0e1a")

        val root = FrameLayout(this)
        root.setBackgroundColor(Color.parseColor("#0b0e1a"))

        webView = WebView(this)
        webView.setBackgroundColor(Color.parseColor("#0b0e1a"))
        with(webView.settings) {
            javaScriptEnabled = true
            domStorageEnabled = true
            databaseEnabled = true
            allowFileAccess = false
            allowContentAccess = false
            mediaPlaybackRequiresUserGesture = false
            builtInZoomControls = false
            displayZoomControls = false
            useWideViewPort = true
            loadWithOverviewMode = true
        }
        webView.addJavascriptInterface(Bridge(), "NexaAndroid")
        webView.webViewClient = object : WebViewClient() {
            override fun shouldInterceptRequest(
                view: WebView,
                request: WebResourceRequest
            ): WebResourceResponse? {
                val url = request.url
                if (url.host != HOST) {
                    // Fully offline: block anything that is not our bundle.
                    return WebResourceResponse(
                        "text/plain", "utf-8", 403, "Offline",
                        emptyMap(), ByteArrayInputStream(ByteArray(0))
                    )
                }
                val path = (url.path ?: "/").removePrefix("/")
                    .ifEmpty { "index.html" }
                if (path.contains("..")) return null
                return try {
                    val stream = assets.open("studio/$path")
                    WebResourceResponse(
                        mimeFor(path), encodingFor(path), 200, "OK",
                        mapOf(
                            "Cache-Control" to "no-cache",
                            "Access-Control-Allow-Origin" to "*"
                        ), stream
                    )
                } catch (e: Exception) {
                    WebResourceResponse(
                        "text/plain", "utf-8", 404, "Not Found",
                        emptyMap(),
                        ByteArrayInputStream("not found: $path".toByteArray())
                    )
                }
            }

            override fun onPageFinished(view: WebView, url: String) {
                view.evaluateJavascript(BRIDGE_JS, null)
            }
        }
        webView.webChromeClient = object : WebChromeClient() {
            override fun onShowFileChooser(
                view: WebView,
                callback: android.webkit.ValueCallback<Array<Uri>>,
                params: FileChooserParams
            ): Boolean {
                fileChooserCallback?.onReceiveValue(null)
                fileChooserCallback = callback
                val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = "*/*"
                    putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                }
                @Suppress("DEPRECATION")
                startActivityForResult(intent, REQ_CHOOSER)
                return true
            }
        }
        root.addView(
            webView,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            )
        )

        // Splash: official logo centered on the dark background, fades out.
        val splash = ImageView(this)
        splash.setImageResource(R.drawable.logo)
        splash.scaleType = ImageView.ScaleType.CENTER_INSIDE
        splash.setBackgroundColor(Color.parseColor("#0b0e1a"))
        val size = (220 * resources.displayMetrics.density).toInt()
        root.addView(
            splash,
            FrameLayout.LayoutParams(size, size, Gravity.CENTER)
        )
        splash.postDelayed({
            splash.animate().alpha(0f).setDuration(450)
                .withEndAction { root.removeView(splash) }.start()
        }, 900)

        setContentView(root)
        if (savedInstanceState == null) {
            webView.loadUrl("https://$HOST/index.html")
        } else {
            webView.restoreState(savedInstanceState)
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        webView.saveState(outState)
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        if (webView.canGoBack()) webView.goBack()
        else @Suppress("DEPRECATION") super.onBackPressed()
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
        when (requestCode) {
            REQ_SAVE -> {
                val id = pendingSaveId ?: return
                pendingSaveId = null
                var canceled = true
                if (resultCode == RESULT_OK) {
                    data?.data?.let { uri ->
                        try {
                            contentResolver.openOutputStream(uri, "wt")?.use {
                                it.write(pendingSaveContent.toByteArray(Charsets.UTF_8))
                            }
                            canceled = false
                        } catch (e: Exception) {
                            canceled = true
                        }
                    }
                }
                resolveJs(id, JSONObject().put("canceled", canceled).toString())
            }
            REQ_OPEN -> {
                val id = pendingOpenId ?: return
                pendingOpenId = null
                val files = JSONArray()
                if (resultCode == RESULT_OK && data != null) {
                    val uris = mutableListOf<Uri>()
                    data.clipData?.let { clip ->
                        for (i in 0 until clip.itemCount) uris.add(clip.getItemAt(i).uri)
                    }
                    if (uris.isEmpty()) data.data?.let { uris.add(it) }
                    for (uri in uris) {
                        try {
                            val name = queryName(uri) ?: "imported.nx"
                            val content = contentResolver.openInputStream(uri)
                                ?.readBytes()?.toString(Charsets.UTF_8) ?: ""
                            files.put(
                                JSONObject().put("name", name)
                                    .put("content", content)
                            )
                        } catch (e: Exception) {
                            // Skip unreadable files; Studio reports what arrived.
                        }
                    }
                }
                resolveJs(id, files.toString())
            }
            REQ_CHOOSER -> {
                val callback = fileChooserCallback
                fileChooserCallback = null
                if (resultCode == RESULT_OK && data != null) {
                    val uris = mutableListOf<Uri>()
                    data.clipData?.let { clip ->
                        for (i in 0 until clip.itemCount) uris.add(clip.getItemAt(i).uri)
                    }
                    if (uris.isEmpty()) data.data?.let { uris.add(it) }
                    callback?.onReceiveValue(uris.toTypedArray())
                } else {
                    callback?.onReceiveValue(null)
                }
            }
        }
    }

    private fun queryName(uri: Uri): String? {
        contentResolver.query(uri, null, null, null, null)?.use { cursor ->
            val idx = cursor.getColumnIndex(android.provider.OpenableColumns.DISPLAY_NAME)
            if (idx >= 0 && cursor.moveToFirst()) return cursor.getString(idx)
        }
        return uri.lastPathSegment
    }

    private fun resolveJs(id: String, json: String) {
        val safeId = JSONObject.quote(id)
        webView.post {
            webView.evaluateJavascript(
                "window.__nexaResolve && window.__nexaResolve($safeId, $json);", null
            )
        }
    }

    inner class Bridge {
        @JavascriptInterface
        fun saveFile(id: String, name: String, content: String) {
            runOnUiThread {
                pendingSaveId = id
                pendingSaveContent = content
                val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = "text/plain"
                    putExtra(Intent.EXTRA_TITLE, name)
                }
                @Suppress("DEPRECATION")
                startActivityForResult(intent, REQ_SAVE)
            }
        }

        @JavascriptInterface
        fun openFiles(id: String) {
            runOnUiThread {
                pendingOpenId = id
                val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = "*/*"
                    putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                }
                @Suppress("DEPRECATION")
                startActivityForResult(intent, REQ_OPEN)
            }
        }
    }

    private fun mimeFor(path: String): String = when {
        path.endsWith(".html") -> "text/html"
        path.endsWith(".js") || path.endsWith(".mjs") -> "text/javascript"
        path.endsWith(".css") -> "text/css"
        path.endsWith(".wasm") -> "application/wasm"
        path.endsWith(".json") || path.endsWith(".map") -> "application/json"
        path.endsWith(".png") -> "image/png"
        path.endsWith(".jpg") || path.endsWith(".jpeg") -> "image/jpeg"
        path.endsWith(".svg") -> "image/svg+xml"
        path.endsWith(".ttf") -> "font/ttf"
        path.endsWith(".woff") -> "font/woff"
        path.endsWith(".woff2") -> "font/woff2"
        path.endsWith(".nx") || path.endsWith(".txt") || path.endsWith(".md") ->
            "text/plain"
        else -> "application/octet-stream"
    }

    private fun encodingFor(path: String): String? =
        if (mimeFor(path).startsWith("text/") ||
            mimeFor(path) == "application/json"
        ) "utf-8" else null

    companion object {
        private const val HOST = "nexastudio.local"
        private const val REQ_SAVE = 4101
        private const val REQ_OPEN = 4102
        private const val REQ_CHOOSER = 4103

        // Same shape the desktop (Electron) preload exposes, so the bundled
        // Studio code path is identical: window.nexaDesktop.saveFile/openFiles.
        private const val BRIDGE_JS = """
            (function () {
              if (window.nexaDesktop) return;
              var pending = {};
              var seq = 0;
              window.__nexaResolve = function (id, value) {
                var p = pending[id];
                if (p) { delete pending[id]; p(value); }
              };
              function call(fn, args) {
                return new Promise(function (resolve) {
                  var id = "cb" + (++seq);
                  pending[id] = resolve;
                  fn.apply(null, [id].concat(args));
                });
              }
              window.nexaDesktop = {
                saveFile: function (name, content) {
                  return call(window.NexaAndroid.saveFile.bind(window.NexaAndroid),
                              [name, content]);
                },
                openFiles: function () {
                  return call(window.NexaAndroid.openFiles.bind(window.NexaAndroid), []);
                }
              };
            })();
        """
    }
}
