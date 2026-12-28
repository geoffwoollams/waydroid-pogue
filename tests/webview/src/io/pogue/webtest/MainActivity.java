package io.pogue.webtest;

import android.app.Activity;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Log;
import android.webkit.JavascriptInterface;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

/** Shows a page of its own (assets/page.html) as games show their ads and shops, and logs what the page finds. */
public class MainActivity extends Activity {
    private static final String OWN = "https://game.invalid/";
    private long began;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        began = SystemClock.elapsedRealtime();
        WebView view = new WebView(this);
        long made = SystemClock.elapsedRealtime() - began;
        Log.i("WebTest", "webview: " + WebView.getCurrentWebViewPackage().versionName + ", made in " + made + " ms");
        WebSettings settings = view.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setMediaPlaybackRequiresUserGesture(false);
        view.setWebChromeClient(new WebChromeClient());
        view.setWebViewClient(new WebViewClient() {
            @Override public WebResourceResponse shouldInterceptRequest(WebView v, WebResourceRequest r) {
                if (!r.getUrl().toString().startsWith(OWN)) return null;
                try {
                    return new WebResourceResponse("text/html", "utf-8", getAssets().open(r.getUrl().getLastPathSegment()));
                } catch (Exception e) {
                    return null;
                }
            }
            @Override public boolean onRenderProcessGone(WebView v, android.webkit.RenderProcessGoneDetail d) {
                Log.i("WebTest", "the page's process is gone, crashed: " + d.didCrash());
                return true;
            }
        });
        view.addJavascriptInterface(new Object() {
            @JavascriptInterface public void say(String text) {
                Log.i("WebTest", text);
            }
            @JavascriptInterface public void done() {
                Log.i("WebTest", "all in " + (SystemClock.elapsedRealtime() - began) + " ms");
            }
        }, "game");
        setContentView(view);
        view.loadUrl(OWN + "page.html");
    }
}
