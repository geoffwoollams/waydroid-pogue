package io.pogue.gmstest;

import android.app.Application;

import com.android.billingclient.api.BillingClient;
import com.android.billingclient.api.PendingPurchasesParams;
import com.android.installreferrer.api.InstallReferrerClient;
import com.android.installreferrer.api.InstallReferrerStateListener;
import com.google.android.gms.games.AuthenticationResult;
import com.google.android.gms.games.PlayGames;
import com.google.android.gms.games.PlayGamesSdk;
import com.google.android.gms.tasks.Task;
import com.google.android.gms.tasks.Tasks;
import com.google.android.play.core.integrity.IntegrityManagerFactory;
import com.google.android.play.core.integrity.IntegrityTokenRequest;
import com.google.android.play.core.review.ReviewManagerFactory;
import com.google.firebase.FirebaseApp;
import com.google.firebase.FirebaseOptions;
import com.google.firebase.dynamiclinks.FirebaseDynamicLinks;

import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.TimeUnit;

/** Today's libraries: Play Games v2, Billing 9, Play Integrity, in-app review, Firebase's links, the install referrer. */
class Variant {
    interface Ask<T> {
        Task<T> ask();
    }

    /** Play Games wants to be called from the main thread. */
    private static <T> Task<T> onMain(MainActivity a, Ask<T> ask) throws Exception {
        CompletableFuture<Task<T>> f = new CompletableFuture<>();
        a.runOnUiThread(() -> {
            try {
                f.complete(ask.ask());
            } catch (Throwable e) {
                f.completeExceptionally(e);
            }
        });
        return f.get();
    }

    static void start(Application app) {
        PlayGamesSdk.initialize(app);
        FirebaseApp.initializeApp(app, new FirebaseOptions.Builder().setApplicationId("1:1234567890:android:0")
                .setApiKey("made-up").setProjectId("made-up").build());
    }

    static void checks(MainActivity a) {
        a.check("Play Games isAuthenticated", () -> {
            AuthenticationResult r = Tasks.await(onMain(a, () -> PlayGames.getGamesSignInClient(a).isAuthenticated()), MainActivity.TIMEOUT, TimeUnit.SECONDS);
            return MainActivity.want(false, r.isAuthenticated());
        });
        a.check("Play Games signIn", () -> {
            AuthenticationResult r = Tasks.await(onMain(a, () -> PlayGames.getGamesSignInClient(a).signIn()), MainActivity.TIMEOUT, TimeUnit.SECONDS);
            return MainActivity.want(false, r.isAuthenticated());
        });
        a.check("Play Games achievements", () -> {
            PlayGames.getAchievementsClient(a).unlock("made-up");
            return "status " + MainActivity.want(4, MainActivity.failure(onMain(a, () -> PlayGames.getAchievementsClient(a).getAchievementsIntent())));
        });
        a.check("billing", () -> Billing.connect(BillingClient.newBuilder(a)
                .setListener((r, p) -> { })
                .enablePendingPurchases(PendingPurchasesParams.newBuilder().enableOneTimeProducts().build())
                .build()));
        a.check("Play Integrity", () -> "status " + MainActivity.failure(
                IntegrityManagerFactory.create(a).requestIntegrityToken(IntegrityTokenRequest.builder()
                        .setNonce("cG9ndWUgdGVzdCBub25jZSBwb2d1ZQ").setCloudProjectNumber(1).build())));
        a.check("in-app review", () -> {
            try {
                return "status " + MainActivity.failure(ReviewManagerFactory.create(a).requestReviewFlow());
            } catch (ExecutionException e) { // its own exception, without a status
                return e.getCause().getMessage();
            }
        });
        a.check("Firebase link the game was opened with", () -> "link " + Tasks.await(
                FirebaseDynamicLinks.getInstance().getDynamicLink(a.getIntent()), MainActivity.TIMEOUT, TimeUnit.SECONDS));
        a.check("making a Firebase link", () -> "status " + MainActivity.want(7, MainActivity.failure(
                FirebaseDynamicLinks.getInstance().createDynamicLink().setLongLink(android.net.Uri.parse("https://example.com/")).buildShortDynamicLink())));
        a.check("install referrer", () -> {
            CompletableFuture<Integer> f = new CompletableFuture<>();
            InstallReferrerClient c = InstallReferrerClient.newBuilder(a).build();
            c.startConnection(new InstallReferrerStateListener() {
                @Override
                public void onInstallReferrerSetupFinished(int code) {
                    f.complete(code);
                }

                @Override
                public void onInstallReferrerServiceDisconnected() {
                }
            });
            MainActivity.want(InstallReferrerClient.InstallReferrerResponse.OK, f.get(MainActivity.TIMEOUT, TimeUnit.SECONDS));
            String from = c.getInstallReferrer().getInstallReferrer();
            c.endConnection();
            return MainActivity.want("utm_source=(not%20set)&utm_medium=(not%20set)", from);
        });
    }
}
