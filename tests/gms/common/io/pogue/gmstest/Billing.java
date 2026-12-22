package io.pogue.gmstest;

import com.android.billingclient.api.BillingClient;
import com.android.billingclient.api.BillingClientStateListener;
import com.android.billingclient.api.BillingResult;

import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

class Billing {
    static String connect(BillingClient client) throws Exception {
        CompletableFuture<BillingResult> f = new CompletableFuture<>();
        client.startConnection(new BillingClientStateListener() {
            @Override
            public void onBillingSetupFinished(BillingResult r) {
                f.complete(r);
            }

            @Override
            public void onBillingServiceDisconnected() {
                f.completeExceptionally(new IllegalStateException("disconnected"));
            }
        });
        BillingResult r = f.get(MainActivity.TIMEOUT, TimeUnit.SECONDS);
        client.endConnection();
        MainActivity.want(BillingClient.BillingResponseCode.BILLING_UNAVAILABLE, r.getResponseCode());
        return "billing unavailable (" + r.getDebugMessage() + ")";
    }
}
