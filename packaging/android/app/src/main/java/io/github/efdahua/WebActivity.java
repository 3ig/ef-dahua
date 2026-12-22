package io.github.efdahua;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.view.ViewGroup;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

/** The web page that a device has itself. */
public class WebActivity extends Activity {
    private WebView page;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Uri address = getIntent().getData();
        page = new WebView(this);
        WebSettings settings = page.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        // The pages are made for large screens.
        settings.setUseWideViewPort(true);
        settings.setLoadWithOverviewMode(true);
        settings.setBuiltInZoomControls(true);
        settings.setDisplayZoomControls(false);
        page.setWebChromeClient(new WebChromeClient()); // for questions of the page
        page.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                Uri to = request.getUrl();
                if (!request.isForMainFrame() || String.valueOf(to.getHost()).equals(address.getHost())) return false;
                // Anything else belongs in the browser.
                boolean web = "http".equals(to.getScheme()) || "https".equals(to.getScheme());
                if (web && request.hasGesture()) {
                    try {
                        startActivity(new Intent(Intent.ACTION_VIEW, to));
                    } catch (ActivityNotFoundException e) {
                        // There is no browser.
                    }
                }
                return true;
            }
        });
        // Not under the bars of the system.
        page.setFitsSystemWindows(true);
        setContentView(page);
        page.loadUrl(address.toString());
    }

    @Override
    public void onBackPressed() {
        if (page.canGoBack()) page.goBack();
        else super.onBackPressed();
    }

    @Override
    protected void onDestroy() {
        ((ViewGroup) page.getParent()).removeView(page);
        page.destroy();
        super.onDestroy();
    }
}
