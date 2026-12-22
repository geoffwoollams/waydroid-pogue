package io.pogue.gms;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.IBinder;
import android.os.IInterface;
import android.os.Parcel;
import android.os.RemoteException;

/** What Play services says when the player has deleted their advertising ID: all zeros, tracking limited. */
public class AdvertisingIdService extends Service {
    private static final String INTERFACE = "com.google.android.gms.ads.identifier.internal.IAdvertisingIdService";
    private static final int GET_ID = IBinder.FIRST_CALL_TRANSACTION;
    private static final int IS_TRACKING_LIMITED = IBinder.FIRST_CALL_TRANSACTION + 1;

    @Override
    public IBinder onBind(Intent intent) {
        return new Id();
    }

    private static class Id extends Binder implements IInterface {
        Id() {
            attachInterface(this, INTERFACE);
        }

        @Override
        public IBinder asBinder() {
            return this;
        }

        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
            if (code != GET_ID && code != IS_TRACKING_LIMITED) {
                return super.onTransact(code, data, reply, flags);
            }
            data.enforceInterface(INTERFACE);
            reply.writeNoException();
            if (code == GET_ID) {
                reply.writeString("00000000-0000-0000-0000-000000000000");
            } else {
                reply.writeInt(1);
            }
            return true;
        }
    }
}
