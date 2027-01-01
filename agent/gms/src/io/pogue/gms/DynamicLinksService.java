package io.pogue.gms;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.IBinder;
import android.os.IInterface;
import android.os.Parcel;
import android.os.RemoteException;

/**
 * Firebase's links into an app. Many ask for one before they show anything: "was I installed or
 * opened through a link?" No, never. New links can't be made without a connection.
 */
public class DynamicLinksService extends Service {
    private static final String INTERFACE = "com.google.firebase.dynamiclinks.internal.IDynamicLinksService";
    private static final String CALLBACKS = "com.google.firebase.dynamiclinks.internal.IDynamicLinksCallbacks";
    private static final int GET_LINK = IBinder.FIRST_CALL_TRANSACTION; // both here and in the callbacks
    private static final int CREATE_LINK = IBinder.FIRST_CALL_TRANSACTION + 1;
    private static final int SUCCESS = 0; // CommonStatusCodes
    private static final int NETWORK_ERROR = 7;

    @Override
    public IBinder onBind(Intent intent) {
        return new Broker() {
            @Override
            void connect(IBinder callbacks, boolean validation) throws RemoteException {
                answer(callbacks, validation, SUCCESS, new Links(), null);
            }
        };
    }

    private static class Links extends Binder implements IInterface {
        Links() {
            attachInterface(this, INTERFACE);
        }

        @Override
        public IBinder asBinder() {
            return this;
        }

        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
            if (code != GET_LINK && code != CREATE_LINK) {
                return super.onTransact(code, data, reply, flags);
            }
            data.enforceInterface(INTERFACE);
            IBinder callbacks = data.readStrongBinder();
            if (callbacks != null) {
                Parcel p = Parcel.obtain();
                try {
                    p.writeInterfaceToken(CALLBACKS);
                    writeStatus(p, code == GET_LINK ? SUCCESS : NETWORK_ERROR);
                    p.writeInt(0); // no link
                    callbacks.transact(code, p, null, FLAG_ONEWAY);
                } finally {
                    p.recycle();
                }
            }
            if (reply != null) {
                reply.writeNoException();
            }
            return true;
        }
    }

    /** A Status with only its code, as Google's SafeParcelable: a header and the numbered fields, each with its length. */
    private static void writeStatus(Parcel p, int code) {
        p.writeInt(1); // not null
        p.writeInt(0xffff0000 | 0x4f45); // an object, whose length follows
        p.writeInt(8);
        p.writeInt(4 << 16 | 1); // field 1, of 4 bytes
        p.writeInt(code);
    }
}
