# Cloud Sync

[← User Guide](README.md)

Cloud sync keeps one library the same on several computers. Picto does not have a server of its
own: it writes the library into the folder of the Google Drive or Dropbox app, and that app copies
the folder to your other computers. Each computer keeps a whole copy of the library, with every
original file, so a computer works without the internet and catches up when it is back.

You need the Google Drive app (macOS and Windows) or the Dropbox app (macOS, Windows and Linux) on
every computer, signed in to the same account.

## Turn sync on

1. Open the library on the first computer.
2. Open **Settings → Cloud**.
3. In **Cloud folder**, choose Google Drive or Dropbox. Picto finds their folders in the usual
   places. Choose **Choose Folder…** to pick another folder, for example a shared folder.
4. Click **Turn On Sync**.

Picto puts the library in a folder named `picto` inside the cloud folder and copies the original
of every item there. For a large library this takes a long time, up to hours. Picto shows how many
files are done. You can use Picto, and close the Settings window, while it runs.

## Open the library on another computer

1. Wait until the cloud app on the other computer has copied the `picto` folder.
2. On the other computer, open the Library Manager and click **Open from Cloud…**.
3. Choose the library. Picto lists the libraries it finds in the Google Drive and Dropbox folders;
   click **Look in Another Folder…** for a library in another folder.
4. Type the name that the library gets on this computer, click **Choose Location…** and pick the
   folder that will contain it.

Picto creates the library, fills it with what the cloud folder holds and opens it. A library with
1,000,000 items takes about six minutes. Then Picto downloads the original files in the background.
While it does, a row at the bottom of the window says **Downloading originals** and how many are
left, and an item whose original is not here yet shows a download arrow in place of its picture.
Opening such an item says that the original is still downloading.

Sync never joins two libraries that both have content. To put two libraries together, use
**Merge Libraries…** (see [Library Management](library-management.md)).

## What syncs

Items and their original files, collections, tags and tag groups, ratings, names, notes, links,
dates, folders and the order of their items, smart folders, the library's settings, the settings
of each view, Recently Viewed and "Not duplicate" decisions all sync. Deleting, moving to the Trash
and Delete Permanently sync, and so does undo. Subscriptions do not sync.

A watched folder syncs with its path. Each computer scans only the watched folders whose path
exists on it.

## The state of sync

**Settings → Cloud** shows:

- **Cloud folder**: the cloud app and the folder the library syncs through.
- **State**: **On**, **Paused**, or **Not syncing** with the reason, for example when the cloud
  folder cannot be reached because the cloud app is not running.
- **Last sync**: when Picto last synced with the cloud folder without an error.
- **Changes to send**: whether changes made on this computer wait to be written to the cloud
  folder. Picto writes them within seconds.
- **Originals to download**: how many original files, and how many bytes, are left to download.

Picto syncs every few seconds, and right after you change something.

## Pause, resume and turn off

- **Pause** stops reading and writing the cloud folder. Picto keeps a record of your changes and
  sends them when you click **Resume**.
- **Turn Off…** stops syncing this library on this computer. The library on this computer stays as
  it is. The copy in the cloud folder stays too, and the other computers keep syncing it. Delete
  the library's folder inside `picto` in the cloud folder yourself if no computer uses it any more.
  To sync this library again, open it from the cloud as a new library, or turn sync on again, which
  makes a new cloud copy.

## Original files

- An item that another computer added shows a download arrow until its original is downloaded.
- If the computer that imported an item was lost before it copied the original to the cloud
  folder, the original is missing everywhere else. The item stays, and opening it says the original
  is missing.
- After an item is deleted permanently, its original stays in the cloud folder for about five
  weeks, so that undo on another computer can still find it. Then Picto deletes it from the cloud
  folder. On each computer, the local original is deleted as Delete Permanently deletes it.
- Picto also deletes originals in the cloud folder that no item uses, once another computer
  confirms that it has no item for them either.

## Copies and backups

If you copy a library folder to another computer, or restore an older backup of it, Picto notices
it at the next sync. The copy continues as a computer of its own, so it never writes over what the
original sends.

## When two computers disagree

Sync follows simple rules. In a few rare cases they give a result you might not expect. Each
leaves every computer with the same library.

- When two computers change the same thing before either has synced, the later change wins. If one
  computer rates an item 3 and the other rates it 5 a minute later, the item is rated 5 on both.
- Undoing Delete Permanently does not bring back changes that another computer made to the item
  and that had not arrived yet. If you tag a photo on the laptop while the desktop deletes it
  permanently, and the desktop undoes the deletion before the tag arrives, the photo comes back
  without the tag.
- Deleting a tag also removes it from items that another computer tagged with it before the
  deletion arrived. If the laptop tags a new photo "beach" while the desktop deletes the tag
  "beach", the new photo ends without the tag.
- The tags, rating and folders of a collection belong to the collection, not to its members. If
  one computer groups photos into a collection while another computer rates one of those photos,
  that rating is dropped.
- If one computer repairs an item's file while another computer changes the item, that change is
  lost. For example, a note added on the laptop disappears when the desktop repairs the item's file
  at the same time.
- A computer whose cloud app was stopped for more than 30 days around the time a tag was renamed
  can lose a tag change it made in that time. If the laptop was off for six weeks, and someone
  renamed the tag "cat" to "cats" while it was off, a "cat" tag that the laptop added just before
  it went off can be lost.
