package io.pogue.gms;

import android.os.Binder;
import android.os.Bundle;
import android.os.IBinder;
import android.os.IInterface;
import android.os.Parcel;
import android.os.RemoteException;

/**
 * The first half of every Play services connection. Google's client library binds a service and
 * calls IGmsServiceBroker, whose requests all begin with an IGmsCallbacks to report to. The parcels
 * are written by hand: the interfaces are Google's own, and this is all there is to them here.
 * (microG's AIDL files document them.)
 */
abstract class Broker extends Binder implements IInterface {
    private static final String INTERFACE = "com.google.android.gms.common.internal.IGmsServiceBroker";
    private static final String CALLBACKS = "com.google.android.gms.common.internal.IGmsCallbacks";
    private static final int VALIDATE_ACCOUNT = FIRST_CALL_TRANSACTION + 46;
    private static final int ON_POST_INIT_COMPLETE = FIRST_CALL_TRANSACTION;
    private static final int ON_ACCOUNT_VALIDATION_COMPLETE = FIRST_CALL_TRANSACTION + 1;

    Broker() {
        attachInterface(this, INTERFACE);
    }

    /** Someone wants the service: say what comes of it with answer(). */
    abstract void connect(IBinder callbacks, boolean validation) throws RemoteException;

    /** A ConnectionResult code, with the service itself if that is SUCCESS (0). */
    static void answer(IBinder callbacks, boolean validation, int result, IBinder service, Bundle params) throws RemoteException {
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(CALLBACKS);
            data.writeInt(result);
            if (!validation) {
                data.writeStrongBinder(service);
            }
            data.writeTypedObject(params, 0);
            callbacks.transact(validation ? ON_ACCOUNT_VALIDATION_COMPLETE : ON_POST_INIT_COMPLETE, data, reply, 0);
            reply.readException();
        } finally {
            reply.recycle();
            data.recycle();
        }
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
        IBinder callbacks = data.readStrongBinder();
        if (callbacks != null) {
            connect(callbacks, code == VALIDATE_ACCOUNT);
        }
        if (reply != null) {
            reply.writeNoException();
        }
        return true;
    }
}
