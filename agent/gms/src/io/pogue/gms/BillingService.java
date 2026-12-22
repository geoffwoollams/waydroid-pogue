package io.pogue.gms;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.Bundle;
import android.os.IBinder;
import android.os.IInterface;
import android.os.Parcel;
import android.os.RemoteException;

/**
 * Google Play billing with nobody signed in: every request gets BILLING_UNAVAILABLE. A game asks
 * whether billing is supported first, and offers no purchases when it isn't.
 */
public class BillingService extends Service {
    private static final String INTERFACE = "com.android.vending.billing.IInAppBillingService";
    private static final int BILLING_UNAVAILABLE = 3;

    // IInAppBillingService's calls that return an int; the other early ones return a Bundle.
    private static final int IS_BILLING_SUPPORTED = IBinder.FIRST_CALL_TRANSACTION;
    private static final int CONSUME_PURCHASE = IBinder.FIRST_CALL_TRANSACTION + 4;
    private static final int IS_PROMO_ELIGIBLE = IBinder.FIRST_CALL_TRANSACTION + 5;
    private static final int IS_BILLING_SUPPORTED_EXTRA = IBinder.FIRST_CALL_TRANSACTION + 9;
    // From here on: (int apiVersion, String package, Bundle extras, callback), nothing returned.
    private static final int FIRST_WITH_CALLBACK = IBinder.FIRST_CALL_TRANSACTION + 1200;
    // delegateToBackend(Bundle, callback): only used once billing is available.
    private static final int DELEGATE_TO_BACKEND = IBinder.FIRST_CALL_TRANSACTION + 2000;

    @Override
    public IBinder onBind(Intent intent) {
        return new Billing();
    }

    private static Bundle unavailable() {
        Bundle b = new Bundle();
        b.putInt("RESPONSE_CODE", BILLING_UNAVAILABLE);
        b.putString("DEBUG_MESSAGE", "Google Play is offline");
        return b;
    }

    private static class Billing extends Binder implements IInterface {
        Billing() {
            attachInterface(this, INTERFACE);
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
            data.enforceInterface(INTERFACE);
            if (code >= FIRST_WITH_CALLBACK) {
                if (code != DELEGATE_TO_BACKEND) {
                    data.readInt();
                    data.readString();
                    data.readTypedObject(Bundle.CREATOR);
                    call(data.readStrongBinder());
                }
                if (reply != null) {
                    reply.writeNoException();
                }
                return true;
            }
            if (reply == null) {
                return true;
            }
            reply.writeNoException();
            switch (code) {
                case IS_BILLING_SUPPORTED:
                case CONSUME_PURCHASE:
                case IS_PROMO_ELIGIBLE:
                case IS_BILLING_SUPPORTED_EXTRA:
                    reply.writeInt(BILLING_UNAVAILABLE);
                    break;
                default:
                    reply.writeTypedObject(unavailable(), 0);
            }
            return true;
        }

        /** Every callback interface here has one method, taking a Bundle. */
        private static void call(IBinder callback) throws RemoteException {
            if (callback == null) {
                return;
            }
            Parcel data = Parcel.obtain();
            try {
                data.writeInterfaceToken(callback.getInterfaceDescriptor());
                data.writeTypedObject(unavailable(), 0);
                callback.transact(FIRST_CALL_TRANSACTION, data, null, FLAG_ONEWAY);
            } finally {
                data.recycle();
            }
        }
    }
}
