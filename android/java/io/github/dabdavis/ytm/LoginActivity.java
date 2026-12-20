package io.github.dabdavis.ytm;

import android.app.Activity;
import android.os.Bundle;
import android.webkit.CookieManager;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

/**
 * Google's sign-in page in a web view. Once it lands on music.youtube.com
 * signed in, its cookies go to Rust (Native.signedIn) and it closes.
 */
public class LoginActivity extends Activity {
    private static final String START = "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&passive=true"
            + "&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue%26next%3Dhttps%253A%252F%252Fmusic.youtube.com%252F";

    private boolean done;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        WebView web = new WebView(this);
        setContentView(web);
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        CookieManager cookies = CookieManager.getInstance();
        cookies.setAcceptCookie(true);
        cookies.setAcceptThirdPartyCookies(web, true);
        web.setWebViewClient(new WebViewClient() {
            @Override
            public void onPageFinished(WebView view, String url) {
                if (done || url == null || !url.startsWith("https://music.youtube.com")) {
                    return;
                }
                String c = cookies.getCookie("https://music.youtube.com");
                if (c != null && (c.contains("SAPISID=") || c.contains("__Secure-3PAPISID="))) {
                    done = true;
                    cookies.flush();
                    Native.signedIn(c);
                    finish();
                }
            }
        });
        web.loadUrl(START);
    }
}
