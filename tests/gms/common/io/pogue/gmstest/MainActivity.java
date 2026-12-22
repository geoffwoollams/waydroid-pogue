package io.pogue.gmstest;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ComponentName;
import android.content.Intent;
import android.content.ServiceConnection;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.net.Uri;
import android.os.Binder;
import android.os.Bundle;
import android.os.IBinder;
import android.os.Parcel;
import android.os.RemoteException;
import android.os.SystemClock;
import android.util.Log;

import com.google.android.gms.ads.identifier.AdvertisingIdClient;
import com.google.android.gms.auth.api.signin.GoogleSignIn;
import com.google.android.gms.auth.api.signin.GoogleSignInOptions;
import com.google.android.gms.common.ConnectionResult;
import com.google.android.gms.common.GoogleApiAvailability;
import com.google.android.gms.common.api.ApiException;
import com.google.android.gms.location.LocationServices;
import com.google.android.gms.security.ProviderInstaller;
import com.google.android.gms.tasks.Task;
import com.google.android.gms.tasks.Tasks;

import java.security.MessageDigest;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.TimeUnit;

/**
 * Does what games do with Play services, through Google's own client libraries, and logs under
 * "GmsTest" what each one said: "PASS|FAIL <check>: <answer> (<ms>)", then "DONE <passed>/<all>".
 * Every check must answer within TIMEOUT: a game that hangs is as broken as one that crashes.
 */
public class MainActivity extends Activity {
    static final String TAG = "GmsTest";
    static final int TIMEOUT = 10; // seconds
    private static final String GOOGLE = "38918a453d07199354f8b19af05ec6562ced5788";

    interface Check {
        /** What was answered; throws if that isn't the harmless answer wanted. */
        String run() throws Exception;
    }

    private int passed, all;
    private volatile CompletableFuture<Integer> result;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        new Thread(this::checks).start();
    }

    @Override
    protected void onActivityResult(int request, int code, Intent data) {
        super.onActivityResult(request, code, data);
        result.complete(code);
    }

    void check(String name, Check c) {
        long t0 = System.nanoTime();
        String line;
        all++;
        try {
            CompletableFuture<String> f = new CompletableFuture<>();
            new Thread(() -> {
                try {
                    f.complete(c.run());
                } catch (Throwable e) {
                    f.completeExceptionally(e);
                }
            }).start();
            line = "PASS " + name + ": " + f.get(2 * TIMEOUT, TimeUnit.SECONDS);
            passed++;
        } catch (ExecutionException e) {
            line = "FAIL " + name + ": " + e.getCause();
        } catch (Exception e) {
            line = "FAIL " + name + ": no answer";
        }
        Log.i(TAG, line + " (" + (System.nanoTime() - t0) / 1000000 + " ms)");
    }

    static String want(Object wanted, Object got) {
        if (!wanted.equals(got)) {
            throw new IllegalStateException("wanted " + wanted + ", got " + got);
        }
        return String.valueOf(got);
    }

    /** The status code a call fails with. */
    static int failure(Task<?> task) throws Exception {
        try {
            throw new IllegalStateException("succeeded: " + Tasks.await(task, TIMEOUT, TimeUnit.SECONDS));
        } catch (ExecutionException e) {
            if (e.getCause() instanceof ApiException) {
                return ((ApiException) e.getCause()).getStatusCode();
            }
            throw e;
        }
    }

    /** Where the next onActivityResult goes. */
    void expect(CompletableFuture<Integer> f) {
        result = f;
    }

    /** Opens a screen for its result, as games do. */
    int open(Intent intent) throws Exception {
        CompletableFuture<Integer> f = new CompletableFuture<>();
        expect(f);
        runOnUiThread(() -> {
            try {
                startActivityForResult(intent, 1);
            } catch (ActivityNotFoundException e) {
                f.completeExceptionally(e);
            }
        });
        return f.get(TIMEOUT, TimeUnit.SECONDS);
    }

    private static String sha1(Signature[] s) throws Exception {
        StringBuilder b = new StringBuilder();
        for (byte x : MessageDigest.getInstance("SHA-1").digest(s[0].toByteArray())) {
            b.append(String.format("%02x", x));
        }
        return s.length + ":" + b;
    }

    @SuppressWarnings("deprecation")
    private void checks() {
        // As a game's splash screen does: the runtime asks again for one that closes at once.
        SystemClock.sleep(3000);
        GoogleApiAvailability google = GoogleApiAvailability.getInstance();
        for (String p : new String[] {"com.google.android.gms", "com.android.vending"}) {
            check("signature of " + p, () -> {
                PackageManager pm = getPackageManager();
                PackageInfo i = pm.getPackageInfo(p, PackageManager.GET_SIGNATURES | PackageManager.GET_SIGNING_CERTIFICATES);
                want("1:" + GOOGLE, sha1(i.signingInfo.getApkContentsSigners()));
                return want("1:" + GOOGLE, sha1(i.signatures));
            });
        }
        check("isGooglePlayServicesAvailable", () -> want(ConnectionResult.SUCCESS, google.isGooglePlayServicesAvailable(this)));
        check("makeGooglePlayServicesAvailable", () -> {
            CompletableFuture<Task<Void>> f = new CompletableFuture<>();
            runOnUiThread(() -> f.complete(google.makeGooglePlayServicesAvailable(this)));
            Tasks.await(f.get(), TIMEOUT, TimeUnit.SECONDS);
            return "available";
        });
        check("ProviderInstaller", () -> {
            ProviderInstaller.installIfNeeded(this);
            return "nothing to install";
        });
        check("advertising ID", () -> {
            AdvertisingIdClient.Info i = AdvertisingIdClient.getAdvertisingIdInfo(this);
            want(true, i.isLimitAdTrackingEnabled());
            return want("00000000-0000-0000-0000-000000000000", i.getId());
        });
        check("a service that isn't there (location)", () -> {
            int code = failure(LocationServices.getFusedLocationProviderClient(this).getLastLocation());
            // The library's own words for "Play services has no such service".
            if (code != ConnectionResult.API_UNAVAILABLE && code != 17) {
                throw new IllegalStateException("status " + code);
            }
            return "status " + code;
        });
        GoogleSignInOptions options = new GoogleSignInOptions.Builder(GoogleSignInOptions.DEFAULT_GAMES_SIGN_IN).build();
        check("GoogleSignIn silently", () -> "status " + want(ConnectionResult.SIGN_IN_REQUIRED,
                failure(GoogleSignIn.getClient(this, options).silentSignIn())));
        check("GoogleSignIn screen", () -> "result " + want(RESULT_CANCELED, open(GoogleSignIn.getClient(this, options).getSignInIntent())));
        check("market: link", () -> {
            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse("market://details?id=" + getPackageName())));
            return "opened";
        });
        check("licence", () -> "response 0x" + Integer.toHexString(licence()));
        Variant.checks(this);
        Log.i(TAG, "DONE " + passed + "/" + all);
        finish();
    }

    /** Google's licence library isn't on Maven; this is the call it makes. */
    private int licence() throws Exception {
        CompletableFuture<Integer> f = new CompletableFuture<>();
        ServiceConnection c = new ServiceConnection() {
            @Override
            public void onServiceConnected(ComponentName name, IBinder service) {
                Parcel p = Parcel.obtain();
                try {
                    p.writeInterfaceToken("com.android.vending.licensing.ILicensingService");
                    p.writeLong(1234);
                    p.writeString(getPackageName());
                    p.writeStrongBinder(new Listener(f));
                    service.transact(IBinder.FIRST_CALL_TRANSACTION, p, null, IBinder.FLAG_ONEWAY);
                } catch (RemoteException e) {
                    f.completeExceptionally(e);
                } finally {
                    p.recycle();
                }
            }

            @Override
            public void onServiceDisconnected(ComponentName name) {
            }
        };
        Intent i = new Intent("com.android.vending.licensing.ILicensingService").setPackage("com.android.vending");
        if (!bindService(i, c, BIND_AUTO_CREATE)) {
            throw new IllegalStateException("could not bind");
        }
        int code = f.get(TIMEOUT, TimeUnit.SECONDS);
        unbindService(c);
        want(0x101, code); // ERROR_CONTACTING_SERVER
        return code;
    }

    private static class Listener extends Binder {
        private static final String INTERFACE = "com.android.vending.licensing.ILicenseResultListener";
        private final CompletableFuture<Integer> answer;

        Listener(CompletableFuture<Integer> answer) {
            attachInterface(null, INTERFACE);
            this.answer = answer;
        }

        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
            if (code != FIRST_CALL_TRANSACTION) {
                return super.onTransact(code, data, reply, flags);
            }
            data.enforceInterface(INTERFACE);
            answer.complete(data.readInt());
            return true;
        }
    }
}
