package app.perebros

import android.Manifest.permission
import android.content.ContentResolver
import android.content.ContentUris
import android.content.Context
import android.content.pm.PackageManager
import android.content.res.AssetFileDescriptor
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.provider.BaseColumns
import android.provider.MediaStore
import android.provider.MediaStore.MediaColumns
import java.io.FileNotFoundException

internal val photoReadPermissions: Array<String> get() = when {
    Build.VERSION.SDK_INT >= 34 -> arrayOf(permission.READ_MEDIA_IMAGES, permission.READ_MEDIA_VIDEO,
        permission.READ_MEDIA_VISUAL_USER_SELECTED)
    Build.VERSION.SDK_INT >= 33 -> arrayOf(permission.READ_MEDIA_IMAGES, permission.READ_MEDIA_VIDEO)
    else -> arrayOf(permission.READ_EXTERNAL_STORAGE)
}

internal fun Context.photoGranted(name: String) = checkSelfPermission(name) == PackageManager.PERMISSION_GRANTED

internal data class PhotoAccess(val images: Boolean, val videos: Boolean, val selected: Boolean) {
    val label get() = when {
        selected && !images && !videos -> "Selected photos and videos"
        images && videos -> "All photos and videos"
        images && selected -> "All photos, selected videos"
        videos && selected -> "Selected photos, all videos"
        images -> "Photos only"
        videos -> "Videos only"
        else -> "No photo or video access"
    }
    val allowed get() = images || videos || selected
}

internal fun Context.photoAccess(): PhotoAccess = if (Build.VERSION.SDK_INT < 33) {
    val read = photoGranted(permission.READ_EXTERNAL_STORAGE)
    PhotoAccess(read, read, false)
} else PhotoAccess(photoGranted(permission.READ_MEDIA_IMAGES), photoGranted(permission.READ_MEDIA_VIDEO),
    Build.VERSION.SDK_INT >= 34 && photoGranted(permission.READ_MEDIA_VISUAL_USER_SELECTED))

internal inline fun visitPhotoMedia(context: Context, access: PhotoAccess, signal: CancellationSignal,
                                   visit: (Uri, String, PhotoRevision) -> Unit) {
    val columns = arrayOf(BaseColumns._ID, MediaColumns.DISPLAY_NAME, MediaColumns.SIZE,
        MediaColumns.DATE_TAKEN, MediaColumns.DATE_MODIFIED)
    val hasGenerations = Build.VERSION.SDK_INT >= 30
    val projection = if (hasGenerations) columns + MediaColumns.GENERATION_MODIFIED else columns
    for (volume in MediaStore.getExternalVolumeNames(context)) {
        val version = if (Build.VERSION.SDK_INT >= 30) MediaStore.getVersion(context, volume) else MediaStore.getVersion(context)
        val collections = listOfNotNull(
            if (access.images || access.selected) MediaStore.Images.Media.getContentUri(volume) else null,
            if (access.videos || access.selected) MediaStore.Video.Media.getContentUri(volume) else null
        )
        for (collection in collections) {
            val rows = context.contentResolver.query(collection, projection, "${MediaColumns.IS_PENDING} = 0", null,
                "${BaseColumns._ID} ASC", signal) ?: throw ProtocolError("Could not read the media library.")
            rows.use { cursor ->
                while (cursor.moveToNext()) {
                    signal.throwIfCanceled()
                    val revision = PhotoRevision(cursor.getString(1).orEmpty(), cursor.getLong(2), cursor.getLong(3),
                        cursor.getLong(4), if (hasGenerations) cursor.getLong(5) else 0)
                    visit(ContentUris.withAppendedId(collection, cursor.getLong(0)), version, revision)
                }
            }
        }
    }
}

internal fun ContentResolver.openPhotoOriginal(uri: Uri, signal: CancellationSignal): AssetFileDescriptor {
    val original = MediaStore.setRequireOriginal(uri)
    return (if (Build.VERSION.SDK_INT >= 31) {
        val options = Bundle().apply { putBoolean(MediaStore.EXTRA_ACCEPT_ORIGINAL_MEDIA_FORMAT, true) }
        openTypedAssetFileDescriptor(original, "*/*", options, signal)
    } else openAssetFileDescriptor(original, "r", signal)) ?: throw FileNotFoundException()
}
