package io.pogue.gms;

import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.Bundle;
import android.os.IBinder;
import android.os.IInterface;
import android.os.Parcel;
import android.os.RemoteException;

/**
 * Answers a Play services connection with "sign-in required", as the real one does when nobody is
 * signed in. If the game then asks to sign in, CancelActivity cancels it.
 *
 * Google's client library binds a service and calls IGmsServiceBroker, whose requests all begin
 * with an IGmsCallbacks to report to. The parcels are written by hand: the interfaces are
 * Google's own, and this is all there is to them here. (microG's AIDL files document them.)
 */
public class SignedOutService extends Service {
    private static final String BROKER = "com.google.android.gms.common.internal.IGmsServiceBroker";
    private static final String CALLBACKS = "com.google.android.gms.common.internal.IGmsCallbacks";
    private static final int VALIDATE_ACCOUNT = IBinder.FIRST_CALL_TRANSACTION + 46;
    private static final int ON_POST_INIT_COMPLETE = IBinder.FIRST_CALL_TRANSACTION;
    private static final int ON_ACCOUNT_VALIDATION_COMPLETE = IBinder.FIRST_CALL_TRANSACTION + 1;
    private static final int SIGN_IN_REQUIRED = 4; // ConnectionResult.SIGN_IN_REQUIRED

    @Override
    public IBinder onBind(Intent intent) {
        return new Broker();
    }

    private class Broker extends Binder implements IInterface {
        Broker() {
            attachInterface(this, BROKER);
        }

        @Override
        public IBinder asBinder() {
            return this;
        }

        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
            if (code < FIRST_CALL_TRANSACTION || code > LAST_CALL_TRANSACTION) {
                return super.onTransact(code, data, reply, flags);
            }
            data.enforceInterface(BROKER);
            IBinder callbacks = data.readStrongBinder();
            if (callbacks != null) {
                refuse(callbacks, code == VALIDATE_ACCOUNT);
            }
            if (reply != null) {
                reply.writeNoException();
            }
            return true;
        }
    }

    private void refuse(IBinder callbacks, boolean validation) throws RemoteException {
        Bundle params = new Bundle();
        params.putParcelable("pendingIntent", PendingIntent.getActivity(this, 0,
                new Intent(this, CancelActivity.class), PendingIntent.FLAG_IMMUTABLE));
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(CALLBACKS);
            data.writeInt(SIGN_IN_REQUIRED);
            if (!validation) {
                data.writeStrongBinder(null);
            }
            data.writeTypedObject(params, 0);
            callbacks.transact(validation ? ON_ACCOUNT_VALIDATION_COMPLETE : ON_POST_INIT_COMPLETE, data, reply, 0);
            reply.readException();
        } finally {
            reply.recycle();
            data.recycle();
        }
    }
}
