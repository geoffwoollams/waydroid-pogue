package io.pogue.gmstest;

import android.app.Application;

import com.android.billingclient.api.BillingClient;
import com.google.android.gms.common.ConnectionResult;
import com.google.android.gms.common.api.GoogleApiClient;
import com.google.android.gms.games.Games;

import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

/** The libraries of a few years ago, which most Android games were made with: Play Games v1, Billing 4. */
class Variant {
    static void start(Application app) {
    }

    @SuppressWarnings("deprecation")
    static void checks(MainActivity a) {
        a.check("Play Games v1 connect", () -> {
            CompletableFuture<ConnectionResult> f = new CompletableFuture<>();
            new GoogleApiClient.Builder(a).addApi(Games.API).addScope(Games.SCOPE_GAMES)
                    .addOnConnectionFailedListener(f::complete).build().connect();
            ConnectionResult r = f.get(MainActivity.TIMEOUT, TimeUnit.SECONDS);
            MainActivity.want(ConnectionResult.SIGN_IN_REQUIRED, r.getErrorCode());
            // Games then ask the player to sign in, and expect to hear how it went.
            CompletableFuture<Integer> screen = new CompletableFuture<>();
            a.expect(screen);
            r.startResolutionForResult(a, 1);
            return "sign-in required; sign-in screen: result "
                    + MainActivity.want(MainActivity.RESULT_CANCELED, screen.get(MainActivity.TIMEOUT, TimeUnit.SECONDS));
        });
        a.check("billing", () -> Billing.connect(BillingClient.newBuilder(a)
                .setListener((r, p) -> { }).enablePendingPurchases().build()));
    }
}
