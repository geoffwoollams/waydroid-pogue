package io.pogue.gms;

import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.os.Bundle;
import android.os.IBinder;
import android.os.RemoteException;

/**
 * Answers a Play services connection with "sign-in required", as the real one does when nobody is
 * signed in. If the game then asks to sign in, CancelActivity cancels it.
 */
public class SignedOutService extends Service {
    private static final int SIGN_IN_REQUIRED = 4; // ConnectionResult.SIGN_IN_REQUIRED

    @Override
    public IBinder onBind(Intent intent) {
        return new Broker() {
            @Override
            void connect(IBinder callbacks, boolean validation) throws RemoteException {
                refuse(callbacks, validation);
            }
        };
    }

    private void refuse(IBinder callbacks, boolean validation) throws RemoteException {
        Bundle params = new Bundle();
        params.putParcelable("pendingIntent", PendingIntent.getActivity(this, 0,
                new Intent(this, CancelActivity.class), PendingIntent.FLAG_IMMUTABLE));
        Broker.answer(callbacks, validation, SIGN_IN_REQUIRED, null, params);
    }
}
