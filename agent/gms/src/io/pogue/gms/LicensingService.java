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
 * The Play Store's licence check with no connection: "could not reach the server". Whether to
 * run anyway is the game's own decision, as on a phone that is offline. (Real answers are signed
 * for each game, so nothing here could claim that a game is licensed.)
 */
public class LicensingService extends Service {
    private static final String INTERFACE = "com.android.vending.licensing.ILicensingService";
    private static final int CHECK_LICENSE = IBinder.FIRST_CALL_TRANSACTION;
    private static final int CHECK_LICENSE_V2 = IBinder.FIRST_CALL_TRANSACTION + 1;
    private static final int ERROR_CONTACTING_SERVER = 0x101;

    @Override
    public IBinder onBind(Intent intent) {
        return new Licensing();
    }

    private static class Licensing extends Binder implements IInterface {
        Licensing() {
            attachInterface(this, INTERFACE);
        }

        @Override
        public IBinder asBinder() {
            return this;
        }

        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
            if (code != CHECK_LICENSE && code != CHECK_LICENSE_V2) {
                return super.onTransact(code, data, reply, flags);
            }
            data.enforceInterface(INTERFACE);
            if (code == CHECK_LICENSE) {
                data.readLong(); // nonce
            }
            data.readString(); // package
            IBinder listener = data.readStrongBinder();
            if (listener == null) {
                return true;
            }
            Parcel answer = Parcel.obtain();
            try {
                answer.writeInterfaceToken(listener.getInterfaceDescriptor());
                answer.writeInt(ERROR_CONTACTING_SERVER);
                if (code == CHECK_LICENSE) {
                    answer.writeString(null); // signed data
                    answer.writeString(null); // signature
                } else {
                    answer.writeTypedObject(new Bundle(), 0);
                }
                listener.transact(FIRST_CALL_TRANSACTION, answer, null, FLAG_ONEWAY);
            } finally {
                answer.recycle();
            }
            return true;
        }
    }
}
