# Changelog

All notable changes to Symaira Media. Versions follow [Semantic Versioning](https://semver.org/).

Versions 0.1.0 to 0.5.0 were released from the earlier private repository; this repository starts
with a fresh history (D97), so their tags and issue numbers are not part of it.

## [Unreleased]

### Added

- A wish says why nothing fits when its last search found the title but took none of the releases:
  the web names the rule, and web and apps say when it is out there only in other languages
  (#94). The apps need this version of the server for it.

### Changed

- FFmpeg 6.1 is the oldest version the server supports when it runs without the image or the app
  for macOS. With an older one it warns at start (#95).

### Fixed

- A film that is downloaded as a stream package is no longer lost when the app ends while it loads
  (#93).
- Closed captions that begin only later in a film are found when it is scanned (#92). Files scanned
  by 0.14.0 keep their answer until they change. A 4K film takes some seconds longer to scan.

## [0.14.0] - 2026-12-31

### Added

- Sound as it is in the file (D131). What an Apple device cannot play itself (DTS, TrueHD, PCM)
  used to become stereo with 192 kbit/s. At home it is lossless now, with all channels, where the
  device can put them out, otherwise Dolby Digital Plus 5.1. Of several tracks in a language the
  best one plays. Dolby Vision, HDR10+ and Atmos reach devices that know them. Devices say how many
  channels they can put out with `capabilities.pcm_channels`. What a device does not play after all
  the apps ask for again with simpler sound, then without HDR, instead of showing an error.
- Single episodes can be watched now, on all platforms, also of a series that is wished already; the
  wish stays (D134). `POST /api/v1/watch-now` takes `tvmaze_id`, `season` and `episode`, and
  `GET /api/v1/me` says `watch_now_episodes`.
- What plays while it downloads: MP4, M4V and MOV too, single episodes, sets with a password from the
  NZB or the release name, 7z archives, archives in archives and files without an extension (D134).
  When a version does not play, "Watch Now" takes the next one by itself, up to six
  (`attempt` in `GET /api/v1/watch-now/{id}`).
- Each indexer says whether its releases may play while they download (D136), because some forbid
  streaming in their rules. With it off they only download, and "Watch Now" takes versions from
  others. It is on until somebody turns it off. Migration `0066_indexer_streaming`.
- Quality profiles come with three presets, Economy, Standard and Cinema (4K up to 40 GB a film), and
  limit the size per film or episode. More profiles can be added, and each film and series library
  picks one (`PUT /api/v1/libraries/{id}/quality-profile`). On request the server replaces films
  below the profile's target with better versions, one at a time, only with enough space and while no
  indexer is paused; the old file goes to the trash (D133). Only the same film in full length and with
  every language takes its place, and not while somebody watches it. It is off until somebody switches
  it on. Migration `0062_quality_upgrades`.
- Pictures over the timeline (D126): scrubbing through a film or an episode shows the scene at the
  place the remote or the finger is at, on the Apple TV, and wherever Apple's player shows them. The
  server makes them while something plays, a few KB each, and keeps them for 30 days after the last
  viewing, about 10 MB per film. The Apple TV app needs no update for it. There are none for files
  played as they are (MP4) and for films still downloading.
- The Apple TV shows the title, and season and episode of a series, above the timeline.
- More than stars (D129): "Add Your Impression" on the title page and after a film takes a note and
  stars for story, acting, picture and sound, for books story, characters, writing and narration.
  All of it is optional, on the Apple TV by dictation or typing on the iPhone, and on the web too.
  Only the own profile sees it, even when it shares what it watched. `GET /api/v1/titles/{id}`
  sends `review`, `PUT /api/v1/titles/{id}/review` replaces it. Migration `0061_title_review`.
- Titles seen elsewhere can be rated on the spot: "Seen" in the search and in the list of a person's
  titles brings the stars right below, and the preview of a title has the button, too. In the history
  every title that is not in the library has its stars, those of a provider such as Netflix as well.
- A brightness slider at the left edge of the player on iPhone and iPad (D138). It shows and hides
  with the player's controls; afterwards the screen is as bright as before the video.
- Watching together with one press on the Apple TV (D139): "Who's watching?" has a tile for two
  people at once, next to one for each person, and remembers other groups that were put together
  under "Several Together". The remote starts on the last choice. The question "Who is watching
  along?" after every choice is gone. Home names who is watching; pressing that changes it without
  leaving the app. Everyone in the group gets the progress, also with an account of their own.
- Proposals to clean up, remove, try again or grab a release anyway, made by agents or other
  accounts, can be approved or rejected in the web (D140). The start page says when some wait. Until
  now only the API could decide them.
- Each indexer can be kept for the owner's wishes (D141): with "Only for the owner's wishes" on, the
  search, RSS and the download of a release leave it out for wishes of other accounts, also when the
  owner approves them. Some indexers forbid fetching for other people. Off by default. Migration
  `0067_indexer_owner_only`.

### Changed

- The page of a title opens at once in the apps, too. Facts older than a month made it wait up to
  four seconds for Wikidata; they are shown now and renewed for the next time.
- Films start and jump about twice as fast (D132). Segments are 3 s instead of 6 s, go out
  while they are cut, and are cut ahead once for everybody. The server hands ffmpeg each one in a
  single pass; it used to read 4 to 10 s of film too much for the sound, 25 to 60 MB in 4K. Opening
  a title page or a title in "Continue" brings its place into memory. Subtitles come from the index of
  the file, and pictures over the timeline wait while somebody watches.
- "Watch Now" starts within seconds, and a jump into a part that is not there yet takes about one
  (D135). While somebody watches the server asks for no more articles at once than the line needs,
  asks a second time for one that is late, and starts a RAR set of any size from the heads of four
  volumes. It looks a title up once, asks the indexers at the same time and fetches the same NZB only
  once. A drive without space is said at once instead of never.
- Releases are chosen by picture and sound (D133): data rate, HDR, Dolby Vision and the sound format
  count, upscaled versions and 4K in a few GB have no advantage over 1080p any more.
- "What shall we watch tonight?" suggests (D127). What fits the genres a profile watches and what
  critics like comes first, each title with its genre and scores; a title rated below three stars
  does not count for its genres. It used to be the newest titles, all "New in the library". On Home a
  title stands in one row: suggestions leave out what is under "Continue", "Your requests are here",
  the watchlist or "Newly Added". Whoever picks who is watching gets the whole answer.
  `GET /api/v1/tonight` answers up to 40 candidates instead of 20, with `scores` and the reason
  `history` with a genre; `new` means the last 7 days instead of 30.
- After a film the apps ask for stars and offer to remove it from the server, without switching that
  on first (D128). Settings still has the switch; whoever turned it off is not asked. On the Apple TV
  the player closes by itself at the end of a film or of the last episode.
- Home in the apps shows titles only (D137): that a service of the server needs a look or requests
  wait for a decision stands on top of Activity now, which carries the number in the tab bar, a dot in
  the Mac's sidebar and a bell on the Apple TV.

### Fixed

- HEVC films whose pictures refer deep to each other, most 4K ones, had up to three pictures at a
  wrong time every few seconds, a small judder.
- Films whose sound ends before the picture hung in the last seconds, and those whose sound begins
  late skipped their beginning: Apple's player goes by the sound. The server fills in silence now.
- The timeline of films that begin with pictures from before their first key frame was up to a second
  off, and subtitles with it after a jump.
- A jump in a film that was still downloading could hang for 90 s and go on without sound: picture
  and sound are read at two places, and only one of them was served.
- Archives with a password failed after the whole download although the password was in the NZB. A
  release that no password opens ends with the first article.
- Releases in 7z archives, in archives within archives and with names that only look like an
  extension ended with "no video file".
- SABnzbd says "Completed" a moment before it names the folder and missing articles. A download seen
  in that moment ended with "the client reported no path", or a damaged one counted as whole.
- A wish could stand on "downloading" for good when the server stopped just as its download failed:
  nothing searched for it again, and "Watch Now" said there was nothing. Such wishes are searched
  again.
- After deleting a film, the next one could come with the deleted film's subtitles, and with odd
  characters while subtitles were off. The server keeps the subtitles of a playback in memory under
  its number, and the numbers of deleted playbacks were given out again; they no longer are. All
  players were affected, none needs an update. Migration `0063_play_session_identity`.
- The Apple TV's Home Screen shows titles above the app again, not just the app's image (D130). The
  rows went to a folder an Apple TV does not let apps write to; the simulator does, so no test saw
  it. They are posters now: up to three started titles, then the watchlist, "You Might Like" with the
  suggestions for tonight, and what is new.
- "Seen" on a series in the list of an actor's titles was refused: the app sent two ids where the
  server wants one. The app sends one now, and the server takes both.
- The cancel button over a note in a book was an empty circle on the iPhone.
- The audiobook player on the Apple TV was a narrow sheet with little more than the cover: play,
  pause and the chapters lay below its edge, and the remote reached none of them. It fills the screen
  now, with the chapters beside the buttons and the focus on play.
- Built-in torrent engine: a magnet download whose peers do not answer after a restart of the server
  waits and goes on later. It used to fail after two minutes, lose its files and get its release
  blocked, and no other torrent moved until then. The ratio counts what was uploaded before a pause.
- Taking over from other tools: a blocklist of Radarr or Sonarr with more than 1,000 entries comes
  over whole; a viewing history imported while another one is being matched is matched too, and
  assigning a group leaves entries of another title alone; an Audiobookshelf library with audiobooks
  and e-books creates both libraries or none; what the old address of a Plex, Jellyfin or Emby server
  still answers no longer counts for the new one.
- "Clean up now" moves the files of the preview on the page, as far as they are still due and unchanged.
  What became due while the page was open used to go along unseen, and so did a better version that had
  taken the place of an old one. `POST /api/v1/retention/rules/{id}/run` takes the `file` of every row
  of the preview as `files` and refuses a call without. No cleanup and no removal from the app moves a
  file whose size or time on the disk has changed since the last scan. A restore or final deletion that failed no longer
  stays in the journal once it worked, and does not add an entry with every try.
- Web on a phone: the closed menu shows the dot for a service that needs a look, such as a news server
  that does not answer or a full drive. It was only on the entry inside the menu.
- "Watch Now" in the server app for macOS starts while the title is still being downloaded, as in the
  Docker image. The FFmpeg in the app had no HTTP, which the server uses on its own machine to hand
  over a running download, so playback had to wait for the import.
- The Mac server menu notices when setup in the browser is complete. On Apple TV a person's titles
  fill the screen without the heading covering rows, and the remote can reach the demo after typing
  an address. Discovery no longer hides the address field while you edit it on iPhone, iPad and Mac.
  VoiceOver reads book progress even when the Continue tile shows an author, and names the fields of
  the connect screen also once they are filled. At the largest text sizes the controls of that screen
  stand below their text, so no word breaks in the middle.
- Watch Together: a pause, play or jump was often undone a moment later, closing the player lost the
  place reached, and after leaving a session, or after the host ended it, progress was no longer saved.
- On the Apple TV the way to the whole watchlist on Home is reached going down from any column, and
  Menu returns to the same place.
- Search and an actor's titles offered "Seen" again for a title already marked, and pressing it added
  a second view. They start with "Seen Elsewhere" and your stars now, also for titles that are not in
  the library. The server sends `seen`, `rating` and `known_title_id` with these hits.
- Downloading a film for offline use no longer fails now and then with "The download could not be
  saved" although everything had arrived.
- When Wikidata is busy it is asked again after a moment. If it stays busy, search and an actor's
  titles say so instead of "nothing found", and matching files is tried again later.
- Text subtitles inside an MP4 file appear at once when the film goes through the server. The first
  ones waited while the whole track was read, which could take several seconds from a hard disk.
- The Apple apps no longer offer a "CC" track that shows nothing for films without captions. The
  next scan looks at every video once more for this.
- Films with closed captions in the picture did not play from a Mac server when the picture had to be
  converted. They play now, without the captions.
- Built-in torrent engine: a torrent removed and added again at once could start with the old upload
  count, count as already seeded, or be cleaned up with its folder.
- A download that its client put straight into a library is no longer removed together with its entry
  in the client, or when the built-in torrent engine is done seeding. That also holds when library and
  downloads are the same folder under two names, as two mounts of a container can be. A download folder
  that lies inside a library is not tidied up any more; keep the two apart.
- An account limited to some libraries no longer sees or repeats failed tasks of the others, imports
  and searches included, in the list of errors and through proposals to try again. Tasks that belong
  to no single library are for accounts without that limit.
- Watch Together: a device whose clock is a few seconds ahead no longer blocks what others do next.
- Web: an active download stays in the queue, with its buttons, however many newer ones there are. When
  the browser rejects a field in a closed section, the section opens and the field gets the focus.

### Security

- An article on a news server could claim a file of any size, and an article or an archive could go
  on without end: the same article was fetched forever, or memory and drive filled up. Articles and
  names are limited now, and archives are unpacked one after the other and only above the disk
  reserve. One that waits for space says so in the list of downloads.
- An account limited to some libraries learned the names of titles, wishes, downloads and failures
  of the others, by number, from the watchlist, the list of errors, the events and "Watch Now". It
  sees and steers downloads, releases and "grab anyway" only for its own libraries now (D143). The
  list of wishes stays one for the whole household.
- The limit for streams at once holds also after a long pause, after a watch session has ended, for
  films sent in one piece and for two starts at the same moment. A right to convert that was taken
  away and a lower limit for playing from outside apply to what is playing already.
- The live events end when the account behind them is locked or loses the right to them.
- A password in the name of a release no longer shows up in proposals. The address the server uses to
  read a running download stays out of error messages and opens only that one download.

## [0.13.0] - 2026-12-27

### Security

- Limits an owner sets for a child profile or another account did not hold everywhere
  (GHSA-55w3-jc4x-6hh3, 0.1.0 to 0.12.0). All of it needed somebody signed in on the server:
  - Leaving a child profile asks for the PIN or the password, but nobody counted the wrong tries.
    Ten in a quarter of an hour now pause it for that device.
  - Devices in a child profile are signed out when it is deleted. They used to go on with all rights
    of the account.
  - A template of rights keeps the libraries, age, bitrate, streams and quotas set for the account.
    Nobody hands on more than the own limits, and an invitation ends when the account that made it
    is disabled, deleted or limited.
  - The right to delete ends at the libraries of the account, for trash, cleanup rules, "keep" and
    proposals too. Approving a proposal covers the files as they were proposed and no others;
    proposals of older versions have to be made again.
- An e-book made for it could contact foreign servers when somebody opened it on an iPhone, iPad or
  Mac, and show a file from outside of its folder (GHSA-9mcw-vv26-wcjf, 0.1.0 to 0.12.0). The reader
  now stays inside the book and has no way to the network. The web reader was not affected.

### Added

- iPhone and iPad tell when a request arrives (D122): the app looks at the server in the background
  and shows a notification with the title; a tap opens it. No push service is involved. The app asks
  once, right after a request, and Settings has the switch. iOS decides when the app may look, so a
  notification can come hours later.
- Back leads to where one was: lists, filters and search results on iPhone, iPad and Mac are as they
  were left, as on the Apple TV, and there now for the search and the watchlist too. On iPhone and
  iPad a swipe from the left edge goes back.

### Changed

- Home, the pages of the media areas and "What shall we watch tonight?" open at once in large
  libraries too. With 18,000 files and 6,000 places they took seconds, and everything else waited
  for them.

### Fixed

- Places and "watched" marks stay when files change: while a disk is not connected, when a film is
  renamed or sorted into another folder, and when a better version takes its place. The next scan
  used to forget where everybody was. An empty library folder is an error now that names its likely
  reason, "Scan now" no longer waits for the next try after one, and a subfolder the server may not
  read no longer keeps everything new out.
- Changing the profile, the account on the Apple TV or signing out files the place in an open
  audiobook, film or book under the profile that was listening, watching or reading. It used to
  land with the next one. Player and reader windows on the Mac close with the change, and
  highlights stay with their profile.
- A film or an episode started again after it was seen is in "Continue" with its place, like the
  first time, and can be taken out of it. Watching it to the end once more is another view in the
  history; going back to a scene is not.
- A place kept offline tells the server when somebody was there (`at` in `PUT /api/v1/progress` and
  `PUT /api/v1/titles/{id}/reading`), and a newer one there stays. A phone that came home used to
  overwrite what was watched on the Apple TV meanwhile.
- Films without an index (`avi`, `ts`, some MP4 and Matroska) start from a slow disk too (#69). The
  server reads such a film once from beginning to end; that went on for nobody when the player gave
  up, and every new try began again. Now it ends, is kept, and serves whoever asks meanwhile; the
  disk reads one such film at a time.
- When the server stops answering, the pages of the apps keep what they had and say so, and load
  again by themselves once it is back. "Continue" and the watchlist used to look empty, and a cover
  that failed once stayed away until the app started again.
- Switching the profile leaves nothing of the last one on screen: marks on a title page, search
  results and lists start over. A title page also shows at once what was marked from a long press
  or after the film, and taking a title off the watchlist says when it did not work.
- A download goes on where the profile stopped on another device, also without the server. What is
  read or heard while the server is away is kept on the device and sent later, downloaded or not,
  and a title the server no longer has does not hold up the rest.
- An e-book or audiobook whose place cannot be asked for says so. It used to start over, and
  seconds later the beginning was the place on every device.
- An audiobook that did not load starts with the next press. Of two opened shortly after each other
  the second plays, at its own place, and the sleep timer's "end of chapter" follows a chapter
  picked by hand.
- A download cancelled while the server prepares it no longer goes on unseen.
- The backup the server makes before an update goes back in with `symmedia restore`, with the
  previous version too, and so does the database a restore puts aside. Both were refused with "not
  a Symaira Media backup". The installation guide says how to go back to the previous version.
- On an iPhone the buttons of a title page, of the codes to watch together and of a tapped
  highlight go into a second row instead of being cut ("Erneut abs…"). A title a profile may not
  see is no longer called gone from the server.
- Cleanup rules leave a film alone that somebody watches for the second time, and a copy that came
  after the viewing: one wished again, in better quality or taken out of the trash. They used to
  take it with the next run. Migration 0060 stores when a file arrived.
- A Plex, Jellyfin, Emby or Audiobookshelf server that always announces one more page no longer
  keeps the server busy for good.

## [0.12.0] - 2026-12-26

### Added

- Your requests are here (D120): Home on iPhone, iPad, Mac, Apple TV and in the web lists the
  requests that reached the library until the profile starts them, the latest first. A series
  shows again when more of it arrives. Before, a finished request was only the state "In the
  library" on another page, and after ten newer titles nothing on Home told of it. "Newly Added"
  no longer repeats them. `GET /api/v1/continue` carries them as `arrived`; older apps ignore it.
- Whoever may approve requests sees on Home and in the web's navigation that some wait, with the
  way to the page that decides (D120).
- The title page in the web shows backdrop, cover, genres, running time, scores, critics, cast,
  director, studio and the trailer like the apps (D121).

### Changed

- Continue watching in the web is one row with pictures instead of a stack of cards: on a phone
  the library starts right below it.
- Covers in the web are loaded in the size they are shown, no longer in the original.

### Fixed

- On phones the services page shows the state of every service right under its name (#71).
- On phones the accounts and invitations tables stand below each other instead of scrolling sideways
  out of reach of the keyboard.
- The requests page no longer says that nothing was wished next to requests that wait.

## [0.11.1] - 2026-12-25

### Security

- A media file made for it could fill the server's memory: its index named the same bytes as many
  pictures or subtitles, ffmpeg wrote them all, and the server kept the whole answer. What ffmpeg
  and ffprobe write is now bounded for segments, subtitles, the packet scan, the file probe and the
  marker analysis; a file beyond the limit fails alone and the server goes on
  (GHSA-w9c5-j95h-rrjw, 0.1.0 to 0.11.0).
- A subtitle file made for it could keep the server busy for seconds per request with style blocks
  that never close (GHSA-grp3-xmhv-m827, 0.11.0).

### Fixed

- Subtitles inside an MP4 and `.srt` or `.vtt` files beside a film are read once instead of again
  for every segment. The first time still takes as long as before (#70).
- A search that a source answers with "too many requests" waits as long as the source asks, and the
  services page shows it. Only the sign-in did that before.
- The page that waits for a film to watch now leads to the title and to the requests.

## [0.11.0] - 2026-12-24

### Added

- Subtitles while watching (D118), on iPhone, iPad, Mac, Apple TV and in the web player: every text
  track of a film or episode and every `.srt` or `.vtt` file beside it (`Film.de.srt`,
  `Film.en.forced.srt`, `Film.en.sdh.srt`). They stay off when the sound is in a language of the
  profile, except forced ones; with foreign sound they show in the profile's first language that is
  there. Turned on in the player of an app they stay on for the next films, turned off they stay
  off for that film. Downloads take the subtitles in the profile's languages along. A subtitle
  segment reads 0.1 MB of a 1 GB film instead of all of it. Subtitles made of pictures (Blu-ray,
  DVD) cannot be shown and are no longer promised on the title page. Players ask for them with
  `capabilities.subtitles` in `POST /api/v1/playback` (`all`, `own` for the profile's languages,
  `apart` for a page that loads the text itself); the answer names them in `subtitles` and
  `subtitle`, the HLS playlist carries them as WebVTT. Older apps do not ask and get the same
  playlists as before.
- Mark episodes and films as watched or unwatched, and take an entry out of Continue without
  deleting its file (D119): long press in the apps, buttons in the web. New:
  `PUT` and `DELETE /api/v1/files/{id}/watched`, `DELETE /api/v1/continue/{id}`, `watched_marks`
  in `GET /api/v1/me`.

### Changed

- Continue follows a series (D119): when an episode is finished, the next one takes its place,
  and a series has one entry instead of one per started episode. The big button of a series
  names and plays that episode; before, it started the first episode again. `GET /api/v1/continue`
  marks such entries with `up_next`, `GET /api/v1/titles/{id}` names the file in `up_next`.
- The page of a series in the web opens only the season the profile is in and starts the next
  episode from the top.
- On iPhone, iPad, Mac and Apple TV the Watch Together button shows people instead of two arrows
  that read as "reload"; the sheet on the iPhone has a title that fits (#67).

### Fixed

- The empty library page in the web shows the first title by itself, as it says; before, it
  stayed empty until it was loaded again.
- A player that is closed before it plays no longer loses the place where a film was left.
- An MP4 film that is not played as it is (another sound track, sound the device cannot play, a
  subtitle file beside it) starts right away. Its first start read the whole file before, over a
  minute from a hard disk.
- On phones the header of short web pages, such as the player, no longer takes a third of the
  screen.
- At the largest text sizes Activity, the title page and the audiobook player no longer reach
  beyond the iPhone screen: badges, scores and buttons wrap, and the scores on a cover stay on
  it (#64).
- At the largest text sizes tiles under Continue and library cards show the whole name; the text
  under narrow covers gets a wider column. A row on Home is as tall as its tallest tile, so the
  resume time under a longer name is no longer cut, at any text size (#18).
- Home reads the state of the server's outside services again when the app comes back to the
  front, so a solved problem no longer stays until the page is pulled down (#65).
- Entries of a long-press menu run on iPhone and iPad when they lie over a filter chip or
  another button (#66).

## [0.10.0] - 2026-12-22

### Added

- Watch now (D108): a film that is not in the library yet gets "Watch Now" next to "Request"
  in the web and in the apps from TestFlight, Xcode and the self-build (not in the App Store
  build). The server wishes it without approval, searches at once and hands a Usenet release
  to the built-in engine, which fetches only the start of each file and the stretch the player
  reads; the player opens after about a minute. The title page then offers "Keep" (the download
  completes and imports like any wish) and "Remove"; an unkept film goes a day after nobody
  watched it. New: `POST /api/v1/watch-now`, `GET` and `DELETE /api/v1/watch-now/{id}`,
  `POST /api/v1/watch-now/{id}/keep`, `watch_now` in `GET /api/v1/me` and `watch_now_id` in
  `GET /api/v1/titles/{id}`; migration 0058.
- Several accounts on one Apple TV (D109): everyone in the household keeps their own account and
  password, and the TV holds all of them. "Who's watching?" shows every account's profiles; "Add
  Account" signs in one more (with the phone or name and password). "Who is watching along?"
  also takes adult profiles of the other accounts, whose progress goes to their own account.
  Signing out removes only the active account.
- Profiles from the app (D110): accounts with "Manage profiles" add profiles in Settings, also
  child profiles with an age limit; `POST /api/v1/profiles` now accepts device tokens. A newly
  paired iPhone, iPad or Mac asks once who uses it when the account has several profiles.
- Falling asleep while watching (D111): with AirPods on an iPhone, iPad or Mac, the app reads
  the head movement while a film or episode plays. A head that stays nearly still for ten
  minutes, or tilts far forward or sideways and stays there for two, brings up "Still Watching?
  Yes (60)"; without an answer the video pauses, the position is saved and the device dims and
  locks by its own settings. Not on the Apple TV (tvOS gives apps no headphone motion) and not
  in watch sessions.
- Books without a Wikidata item (D112): the Books tab of Discover also lists works only Open
  Library knows, and "Book not listed?" requests a book by title, author and format. The search
  then looks for exactly that title and author. `POST /api/v1/wanted` takes `name` and `authors`
  for books instead of `wikidata_id`; migration 0059 (#47).
- Sort and filter in Discover: by popularity, year or title, from and to a year, by original
  language, without what is already here or requested, and for books only in the title or only the
  author. The filters look at every hit of the sources, not only the 20 shown, and say how many
  were left out because their year or language is unknown. `GET /api/v1/discover` takes `sort`,
  `year_from`, `year_to`, `match`, `language` and `status`; the web page keeps all of it in the
  address (#58, #59).
- Sort and filter in the library: best match, recently added, newest, oldest or name, and a range
  of years, in the web and in `GET /api/v1/titles` (`sort`, `year_from`, `year_to`). `GET
  /api/v1/me` says `search_filters: true` (#60).
- The apps on iPhone, iPad, Mac and Apple TV sort and filter their search the same way, in one
  menu that names what is chosen and resets it (#61).
- Access from outside is easier to set up: the Server page says when remote access is on without
  an address, and the owner checks the saved address with one button that tells this server,
  another server, a login portal and silence apart (#36).
- `symmedia serve` in a container says why apps cannot find it over Bonjour and how to change that;
  `deploy/compose.yaml` and the installation guide show host networking (#43).
- The apps name a login portal in front of the server instead of an unclear error (#35), and keep
  the address used from outside right when pairing (#37).

### Changed

- A search in the library shows the best match first instead of the alphabet; `sort=name` brings
  the old order back, also for `GET /api/v1/titles?q=` (#60).

### Fixed

- 3D files that pack both eyes into one picture play as one flat picture on every client instead
  of showing both halves. Files already in the library are checked again once.
- Direct sources share one sign-in for searches and downloads, wait after a login limit instead of
  signing in again and again, and try again or another address of the source when it is briefly
  down (#56).
- Requests, episodes and the Discover preview stay readable at the largest text sizes: the text
  stands above badge and buttons instead of breaking letter by letter (#50).
- Apple TV: Back on "Who is watching along?" returns to the choice of the profile instead of
  leaving the app, selected tiles are readable, and "Add Account" starts on "Sign In with
  Phone" (#53).
- iPhone and iPad: the long-press menu of a Continue tile runs its entries again (#28).
- Without a cover, a card names its title once in the media areas, on "What are we watching
  today?" and in the Discover preview (#23).
- The apps follow a redirect only on the server's own address and port, so a password or token
  never reaches another service on the same machine (#35).
- "Watch Now" on a film that is already requested no longer offers to request or cancel it, says
  that the film stays and leads back to the requests. A card in Discover has one main button (#51).
- The requests list marks films fetched only to watch, says that they go after a day and leads to
  "Keep" and "Remove"; `GET /api/v1/requests` carries `watch_now` (#52).
- The address from outside looks like every other field, and the storage table on Services wraps on
  phones instead of scrolling sideways out of reach of the keyboard (#54).
- A single refused request (HTTP 401 or 403) pauses an indexer for 15 minutes instead of a day;
  the day follows once the indexer names wrong credentials, refuses `t=caps` too, or refuses three
  times in a row (#48).
- A news server no longer stays marked as failing after one refused connection while its downloads
  go through; "too many connections" at sign-in counts as a limit, not as a wrong password (#34).
- The automatic search leaves 3D versions out when a film is wished; picking one by hand still
  works (#45).
- The Books tab of Discover no longer lists scientific articles, theses, blog posts and other
  things with an author that are not books, nor books whose title and authors have little to do
  with the search. They no longer use up places in the results, cannot be requested by their
  Wikidata id, and are left out of a person's titles and of the matching (#57).
- Watch Now, Keep, Remove and "Share What I Watch" work from the paired apps; the server refused
  them for every device token. A device may still change nothing but `share_views` of its
  account, and what stays in the web says so instead of "Ask the server owner" (#49).
- Invitations name the server's address from outside when one is set, also when they are
  created in the home network, so a person elsewhere can open them (#41). The answer of
  `POST /api/v1/invitations` has the full link as `url`; `reachable_from_outside` is true only
  when that link uses the address from outside.
- An address typed into the apps without `https://` tries HTTPS first and then HTTP on port 8484,
  so a server behind a reverse proxy is found as `media.example.org` or `media.example.org:8443`;
  IP addresses and `.local` names stay on HTTP (#42).
- A pause from AirPods that notice the wearer fell asleep reaches the playing video: an
  audiobook opened earlier kept the headphone and lock screen commands and could answer the
  pause while the video played on. The audiobook gives them up when it closes, and starting a video
  closes it (its position is saved). The video keeps the screen on only while it plays, also on
  the Mac, so after such a pause the device dims and locks by its own settings.

## [0.9.0] - 2026-12-16

### Security

- Accounts without the right to watch away from home can no longer use the server from outside
  the home network; they get `remote_not_allowed` (403) in the web and the apps. Before, the
  right was shown but not checked (GHSA-mjw4-6jx6-gfqr).
- Remote detection fails closed behind a reverse proxy: a request that carries proxy headers
  (`Forwarded`, `X-Forwarded-Proto`, `X-Forwarded-Host`) without a usable client address counts
  as remote, and `X-Real-IP`, `CF-Connecting-IP` and `True-Client-IP` are read when
  `X-Forwarded-For` is missing (GHSA-x55r-56g3-jjj4). The installation guide now says to run the
  proxy where it sees the real client address, not behind a container engine that rewrites it.

### Changes

- Series pages in the apps list every episode the server knows: those it lacks show "Not on the
  Server" and, for accounts that may request series, a server button that requests the episode.
  The play and download buttons of episode and version rows show symbols, so the iPhone no
  longer cuts them to "Abspi…". The Apple TV keeps its focus on the row after the request.
  Shipped in TestFlight build 46.

## [0.8.0] - 2026-12-15

### Changes

- One Books area for e-books and audiobooks, as in Apple Books (D107): a work shows once with
  its formats instead of twice, and All Formats, Read and Listen narrow the area (also Continue
  and Requested). The choice is kept per profile on the device; saved area settings move over,
  so a profile that hid books and kept audiobooks now sees audiobooks only. The iPhone tab bar
  fits again without a More tab. The Apple TV keeps its Audiobooks area, as it has no reader.
  `GET /api/v1/areas/books` lists every book work and takes `format=ebook|audiobook`;
  `areas/audiobooks` stays for older apps. The web library shows Books with All, Read and
  Listen. Update the server with the apps: an older server lists only e-books under Books.

### Fixes

- Apps reach the server over Tailscale from outside (D106): iOS treats `100.x` addresses as
  outside the local network and refused plain HTTP to them, so the switch to the address from
  outside failed on cellular. The apps now allow plain HTTP exactly to `100.64.0.0/10` and
  `*.ts.net`; everything else still needs HTTPS. Shipped in TestFlight build 44.

## [0.7.0] - 2026-12-15

### Features

- Away from home without pairing again (D106): with remote access on, the server keeps an
  address from outside (HTTPS, or plain HTTP inside a Tailscale tailnet, set under Server in
  the web) and hands it to signed-in apps. When the home address does not answer, the apps
  check the other address for the same server and switch there and back on their own. Home
  shows one notice instead of one per section when no way to the server works.
- Audiobooks from the app: an M4B (or M4A, MP3) opened from Finder, Files or Mail, picked with
  Add Book or dropped on the window goes to the server's audiobook library like an EPUB goes to
  the book library, joins the work of the same book as its audiobook format and starts playing.
  `POST /api/v1/books` takes audio files, files them as `Author/Title/` from their tags and
  answers `409 no_audiobook_library` when the server has no audiobook library. Before, the app
  refused anything but EPUB and PDF.

## [0.6.0] - 2026-12-14

### Security

- Playback ([GHSA-pjm4-pw42-phg2](https://github.com/danieljustus/symaira-media/security/advisories/GHSA-pjm4-pw42-phg2),
  0.4.0 to 0.5.0): a Matroska file that lists the same seek head many times, or links one to
  itself, kept the server busy for a long time when its playback started, because every link
  was read again. Each linked position is now read once and at most eight are followed. Only
  add media from trusted sources until the server runs 0.6.0.

### Features

- Apple TV Top Shelf with suggestions: above the app on the Home Screen the Apple TV now shows
  rows like Netflix and Prime Video, continue watching first, then the watchlist and newly added
  films and series as posters. Before, it showed titles only while something was started and
  otherwise just the large app image.
- Trailer next to Play (D105): films and series show a Trailer button right beside Play or
  Resume (and beside Request in previews) on iPhone, iPad, Mac and Apple TV. It opens a
  concrete video: Wikidata's, else the one the server finds at TMDB (new route
  `GET /api/v1/trailer`, migration 0057). On Apple TV the YouTube app now plays the trailer
  instead of opening its home screen.
- Disk reserve (D104): the built-in downloads leave 50 GB free (adjustable on the services
  page). A new download starts only when it and its unpacking fit above the reserve, a running
  one waits at the reserve and goes on by itself once there is space. The services page lists
  every drive with free space and reserve and marks it when space runs low.
- Cancelling a download can delete what was fetched and keep the wish on the list
  (`DELETE /api/v1/queue/{id}?requeue=true`).
- Pull to refresh on iPhone and iPad reloads the page and the account from the server.
- The preview of a title outside the library offers the trailer search even when Wikidata
  knows nothing more about it.

- Services page (D103): the web lists every outside service with what it is for, what is
  missing without it and its last real answer (no key, key refused, unreachable since …), and
  takes the TMDB key. Indexers, download ways, news servers and outside servers show whether
  their last call worked. When something needs a look, "Services" carries a dot in the sidebar
  and the owner's apps show a notice on Home, on Apple TV too. New route `GET /api/v1/services`,
  migration 0056.

- Search for the Trailer (D102): a film or series whose open data names no trailer shows
  "Search for the Trailer" on the title page of iPhone, iPad, Mac and Apple TV; it opens the
  YouTube search for its name, year and "Trailer" (on Apple TV in the YouTube app).

- Watch while it downloads (D99, D100): a film the built-in Usenet engine downloads plays
  within seconds. The engine fetches the first article of every file first, then the articles
  at the position being watched; the server finds the film in a plain Matroska file or reads the
  single stored member of a RAR set in place (own header-only RAR4/RAR5 parser, no extraction in
  the server), checks it against the import rules and adds it to the library at the path the
  import will use, so the import takes the row over with progress intact. ffmpeg reads it
  through a loopback-only service; an article no news server has reads as a short gap that
  PAR2 repairs in the finished file.

- Skip Intro and Next Episode (D96): the server finds the opening and the credits of every
  video file, from named chapters and, for series, by comparing the sound of the episodes of a
  season (an own audio fingerprint, ffmpeg as a separate process, one background sweep at a
  time). Web, iPhone, iPad, Mac and Apple TV show "Skip Intro" while the opening runs and "Next
  Episode" from the start of the credits (at the end without known credits); it counts down 10
  seconds and then plays the next episode in the same player, "Watch Credits" hides it until
  the end. Downloads move on to the next downloaded episode. `GET /titles/{id}` carries
  `markers` per file, `POST /playback` also `markers` and `next`.

- Household on the title page (D101, #1): a profile can share what it watched and rated with
  the other accounts of the server ("Share What I Watch", off by default). Title pages on the
  web, iPhone, iPad, Mac and Apple TV list the sharing profiles that saw or rated the title,
  with the date and the stars; guests and agent keys see no such list. Migration 0055.
- Web (#8): while films lack covers and no TMDB key is stored, the home page tells whoever
  manages the server and links to the key field.

### Fixes

- Books: an EPUB whose table of contents is too large (a Bible with an entry per verse) or
  broken is read without chapters instead of being rejected as unreadable.
- Web: the library's notice about unmatched files and the list under media folders count the
  same files; unreadable files show up there with the reason instead of being hidden, so the
  notice no longer leads to an empty list.
- Acquisition: a release without a language tag that carries the wish's German title and "DL"
  (the German scene's mark for the German dub plus the original) counts as German with the
  original sound instead of an assumed English. "DUAL", "WEB.DL" and English titles keep the
  old reading.
- Web "Anfragen": one list grouped by state (downloading, searching, done) instead of three
  overlapping lists that showed the same wish twice with different states. Progress, remaining
  time ("~ 8 h 55 min" instead of "535 min 3 s") and pause or stop sit on the wish itself; done
  and declined wishes are folded away, the empty approval card is gone, and a wish whose title
  is still incomplete no longer says "Schon da". The plain view says "nichts gefunden" or
  "nichts Passendes" instead of raw hit counts.
- Web: a wish's decisions open as their own short page under "Anfragen" instead of the top of
  the whole acquisition setup page, which also added "Erwerb" to the sidebar.
- Web "Erwerb": the blocklist shows its newest 15 entries and folds the rest away (one server
  had 236 entries and a 45,000 px page); reasons read in words ("Import abgelehnt: keine
  Videodatei gefunden") with the raw file list behind "Details", and long reasons no longer
  push the unblock button out of the table. Download paths in the queue and run ids in the
  decisions are advanced view only.
- Web title page: file paths, "Bildqualität ersetzen" and the age override with every country's
  rating are advanced view only (D76); the plain view states the age in one line.
- Web history and watchlist: titles that left the library are laid out like the others, and
  the library source reads "Hier gesehen" so it no longer contradicts "Nicht in der Bibliothek".
- Built-in Usenet engine: a post whose early parts declare a smaller file than later parts reach
  no longer stalls the queue. The file grows to the part; before, every such part rested the
  news server for 30 seconds and was fetched again forever, and every download behind it stayed
  queued.
- Built-in Usenet engine: subjects that quote the release first and the file second
  (`"Name" - "Name.part35.rar" yEnc (1/66)`) name the file after the second part. Before, every
  file of such a post had the release name, so PAR2 files went unrecognised and RAR volumes were
  joined in the wrong order.
- Requests: a queued download says what it waits for in the apps ("it starts once the downloads
  ahead of it are done"); the web request list showed "searching" for it.
- iPhone and iPad player: no bar above the picture any more. "Watch Together" and "Watching
  with?" float over the player while it starts, pauses or ends and step aside while it plays.
- iPhone and iPad: picking seasons and episodes for a series request no longer says the
  account may not; signed-in devices may read a series' episode list.
- Title pages: only a YouTube video that Wikidata marks as trailer or teaser, or a short one
  (up to 5 minutes) without a role, counts as the trailer; whole films and documentaries no
  longer show behind "Watch the Trailer". Cached facts are fetched again once.
- Apple TV: the title page shows the trailer like iPhone, iPad and Mac and opens it in the
  YouTube app; without the app it says so (D98). The search for new films also finds animated
  short and feature films.
- Mac player: one loading spinner instead of two on macOS 26 and later.
- Mac player: no bar above the picture any more. "Watch Together" and "Watching with?" sit in
  the menu of the player's own controls, next to Picture in Picture.
- iPhone and iPad player: "Watch Together" and "Watching with?" show and hide together with
  the player's controls (a tap on the picture) instead of only while it is paused.
- Playback: copied audio no longer loses packets at segment boundaries. In films whose audio
  for a cue sits in the cluster before it, iPhone, iPad and Apple TV ran the sound ahead of
  the picture within a minute.
- Skip Intro: an episode matched by hand gets its intro and credits, cover art and facts like
  an automatic match; a file moved to another episode is analysed again; two versions of the
  same episode are no longer compared with each other, which gave both an intro over the whole
  search window (results of the old pairing are redone once).
- Discover: "Also New" finds series by their German title through Wikidata when TVmaze only
  knows the original title.
- Acquisition: untagged releases of a dubbed series with German episode titles count as
  German, as do their single-word siblings from the same indexer in the same search.
- Built-in Usenet engine: PAR2 sets and videos posted without file extensions are recognised,
  so names are restored and the set repairs as usual.
- RAR extraction: volumes reach the helper over a socket instead of `/dev/fd`, which hung for
  files on external drives; a helper that stays silent for 5 minutes fails its job.
- Web player (#7): keyboard focus returns to the video when a prompt such as Skip Intro
  disappears.
- Web on phones (#17, #19, #21): no sideways scrolling in search and server details at 320
  CSS px, the first library card shows without scrolling, and the sections of the
  acquisition and folder pages fold so their tasks are easier to reach. Rights are unchanged.
- iPhone and iPad (#18): the Continue time stays readable at the largest text sizes.
- Apple title page (#22): Play stays the prominent button when the title is on the watchlist
  or was seen elsewhere.
- Apple shelves (#23): a tile without artwork no longer prints the title twice.
- Apple setup (#26): the server address example shows once and the demo is offered before
  pairing; Apple TV (#24) moves from Home down to Search and Continue as expected.
- Mac server app (#25): a failed start names its reason with a fitting action in the first
  menu (download again, restart, or the log); after fixing the cause, "Start Server" under
  Advanced brings it back without quitting the app.
- Dependencies: tokio 1.54.2, rustls 0.23.49, par2-rs 0.15.2, maud 0.28, CoreKit 0.31.3.

**Upgrade:** migrations 0053 to 0057 (markers, streaming, shared views, service status, TMDB
trailer); the server backs up its database before migrating.

## [0.5.0] - 2026-12-08

### Features

- Acquisition (#100): an indexer can name the language of its releases without a language tag
  (indexer settings, ISO 639-2 code such as `ger`). Untagged releases from it pass the language
  rule with evidence `indexer` instead of being taken for the original language, so a
  German-only indexer no longer loses every release of a Japanese series.
- Acquisition (#100): a release the rules rejected can be grabbed anyway. People with the
  acquisition right use "Grab anyway" in the decision list (`POST /api/v1/decisions/{id}/override`);
  agents can only propose a `grab` command for a person to approve. The decision records who
  overrode which rules. Migration 0052 rebuilds the command table and keeps every wish's link to
  its request; the server backs up the database before migrating.

### Fixes

- Release parser (#101): fansub names such as `[Group] Title 73 [480p]` match their title and
  episode instead of being rejected with `title_mismatch` and `episode_mismatch`.
- Web library (#96, #98): covers are drawn in their real ratio instead of a 2:3 crop, cards
  without a cover keep their own height, toolbars have space below them, the library links and
  the tonight filters wrap as one group, and the empty state names every media folder.
- Web title page (#97): the file row wraps on narrow screens, audio languages and the player's
  track menu show language names, a foreign age rating names its country, and the player box
  keeps its height while the video loads.
- Apple title page (#99): Play and Download stack at accessibility text sizes, the rating stars
  grow with the text, and a trailer without artwork no longer draws the play button over its
  placeholder.

## [0.4.0] - 2026-12-08

### Features

- API contract (#94): `contracts/api-v1.openapi.json` describes every `/api/v1` route with its
  method, path parameters, required right and error answers, generated from the server's route
  table. Golden answers recorded from the in-process server are decoded by the Apple package
  tests, so a renamed or removed field fails `make check` and CI before it reaches an app.
  `make update-api-contract` rewrites both; a macOS CI job runs the SymmediaKit tests.

### Security

- Child profiles can no longer manage accounts, mint pairing codes or agent keys, change TOTP,
  revoke devices or delete the account; switching from a child profile to one with a PIN or a
  looser age cap needs the PIN or password. Wrong watch-session join codes are rate-limited and
  answer a uniform 403.

### Performance

- Media areas load their artwork in one batch and count popular titles in one pass
  (`GET /api/v1/areas/movies` 12.8 ms to 3.4 ms on a 2,500-title library).

### Fixes

- Built-in Usenet engine (#92): obfuscated posts import. RAR volumes are found by their signature
  as well as their name, a PAR2 set restores the real file names before the repair, and a single
  episode download whose inner file names say nothing takes its episode from the download name
  for the largest video. A `no_video_file` rejection names the files it found.
- Series with absolute numbering (#84, Detective Conan `S01E001` to `S01E366` against TVmaze's
  seasons by year) match their episodes in airdate order; an existing library heals on the next
  episode refresh or match run, and a subscription takes only missing episodes again.
- Playback: HEVC above Level 5.1 is announced and streamed as Level 5.1 for HLS, so the Apple TV
  plays such Blu-ray encodes; the cue reader follows a second Matroska SeekHead instead of a full
  packet scan (46 s to 19 ms for a 3 GB episode).
- Search: an empty id search tries the IMDb id, then the name; RSS keeps half of an indexer's
  daily limit for searches; an untagged release carries the series' original language
  (migration 0050); a whole-series wish stays monitored while an aired episode is missing.
- Media areas filter and deduplicate genres Unicode-aware; a title's last view includes Watch
  Together guest visits.
- Web: skip-to-content link, an accessible confirm dialog and readable tables on narrow screens.
- Requests (#91): a monitored wish without a download is searched again after a day instead of
  only once at creation. A staggered tick (every six hours, three wishes at a time, oldest first)
  queues the searches, never past an indexer's daily limit, and leaves the wishes due when no
  indexer can be asked. "Anfragen" shows when the last search ran and how many releases it found
  and accepted (migration 0051).
- Apple apps: "Also New" in the search from Home finds series and books too, not only films (the
  server searches films when no kind is given); request buttons stack when they do not fit side by
  side. Apple TV Home gets the search button iPhone and Mac already have.
- Apple TV: no bar above the picture during playback; "Watch Together" sits in the player's own
  transport bar and names the companions once a session runs.

## [0.3.1] - 2026-12-05

### Performance

- Artwork in the size it is shown: `GET /api/v1/titles/{id}/artwork/{kind}` takes `w=<pixels>`
  and answers a copy scaled to the next step (320 to 2560 px, never larger than the original),
  made once with ffmpeg as a separate process and kept under `<data dir>/artwork/sized/` with its
  own ETag. Posters of up to 2000 × 3000 px and 4K fan art no longer cross the network for a tile;
  WebP, a missing ffmpeg or a failure answer the original.
- Apple apps ask for that size (posters 960, continue stills 1280, backdrops 1920, logos 960 px),
  keep downloaded images on disk across launches (128 MB on Apple TV, 256 MB elsewhere), bound the
  decoded-image cache to 256 MB and show a cached image in the first frame when a tile scrolls back
  into view.
- Apple TV Home loads Continue in one request instead of two, loads watchlist and library
  together, and downloads the Top Shelf stills in the background instead of on the main thread
  before the shelves.

### Fixes

- Requests (#83): a wish settles when its title arrives from another downloader or a copied file,
  checked after every library match and before each search. Series subscriptions only take
  releases with a missing episode, take a season pack only for a season without any file, and take
  nothing automatically when the files use another numbering (absolute episodes against TVmaze's
  yearly seasons).

## [0.3.0] - 2026-12-04

### Watch Together

- Same-device shared watching across profiles of one account (#77, migration 0047): adult profiles
  pick who is watching along in the player (and on Apple TV right after "Who's watching?"), writing
  progress and history to every selected profile under the strictest age limit while counting as
  one stream (`POST /api/v1/together`, `DELETE /api/v1/together/{id}`, `GET /api/v1/together/current`,
  optional `profile_ids` on `POST /api/v1/playback` and `PUT /api/v1/progress`, offline download sync).
- Synchronized multi-device watch sessions within one account (#78, migration 0048): host creates a
  session with a 10-minute single-use 6-character code and QR (`symmedia://watch`), other household
  devices join, pause/play/seek sync via last-write-wins with 1.5 s drift correction and disconnect
  indicators, and all joined devices share one stream slot (`/api/v1/watch-sessions`).
- Guest watch sessions on this server (#79, migration 0049): adult hosts can generate a single-use
  guest QR/code (`GET /api/v1/watch-sessions/{id}/invite`, `POST /api/v1/watch-sessions/{id}/guests`),
  enforcing library rights, combined age limits and R55 privacy (`history_visible_to_admin` masks
  guest names when disabled; agent keys denied). Guest visits appear under "Watched at Others'" in
  Activity and in the guest's own history (`together`) without polluting the host's history, and
  offer an explicit resume check with file-size and duration verification (`GET /api/v1/foreign-views`,
  `POST /api/v1/foreign-views/{id}/resume`).

### Media Areas

- Movies, Series, Books and Audiobooks each get their own area across macOS, iOS, iPadOS and Apple
  TV, replacing the separate Library/Discover tabs and the TV area bar (D95, #76). Every area loads
  in one offline-capable server call (`GET /api/v1/areas/{key}`, right `play`) with genre and
  audience filters (Kids up to 6, Family from the strictest profile age limit), Continue, owned
  titles, For You, Popular Now (own server signals only), and Requested at the bottom.
- Home becomes calmer (Continue, What to Watch Tonight, clickable Watchlist, one mixed Newly Added
  row). Search belongs to the active area (or Home) and offers "My Library" / "Also New" only for
  accounts that may request outside child profiles, keeping owned titles above new hits. On iPhone
  and iPad, Downloads sits as "On This Device" inside Activity.

### Requests

- Activity says why a request is not here yet. In shadow mode the badge reads "Searching, not
  Downloading" and one notice above the list explains it, with a link to the acquisition page
  for accounts that may switch it off; before, the badge said only "Search only". Accepted
  requests read "Searching" with a line that the download follows, waiting ones say who
  approves them.
- A Discover hit opens with a tap on its cover or name: its page once it is in the library, else
  a preview with cover, scores, age, the request with its date and why it has not downloaded
  yet, the way to request it, and the facts of a title page (what critics say, trailer, cast,
  information). New route `GET /api/v1/discover/facts?kind=&wikidata_id=` (right `discover`)
  looks the facts up live in Wikidata and remembers the people's portraits.

### History

- Ratings take half stars, from 0.5 to 5 (migration 0046). The apps fill the stars as far as the
  rating goes instead of putting a plate under each chosen star; the left half of a star gives a
  half, the Apple TV takes half a star off on a second press. The title contract gains `rating`
  (exact) and `star_step` (0.5); `stars` stays whole and rounded for older apps, history and
  watchlist items gain `rating` too. `PUT /api/v1/titles/{id}/stars` accepts halves.
- A title the profile has seen says so on its page: Play reads "Play Again" for a film seen in
  the library, and "Seen on 4 Dec 2026, 15:20" (with the provider, if any) takes the place of
  "Mark as Seen Elsewhere"; a hand-made mark keeps its button with the date to undo it. The
  title contract gains `last_watched_at` and `watched_sources` for the active profile.
- Settings, "After Watching": with "Ask for a Rating" on, a film watched to the end asks for
  stars when the player closes, and accounts with the delete right can remove it from the server
  with one tap. The files go to the server's trash; history and rating stay. The switch is per
  device and off by default.

### Series

- Every episode shows its TVmaze score (0 to 10) next to its name: on the web as `★ 8.3`, in the
  apps with the same TVmaze mark as the title. Episodes with too few votes show none. Series
  imported earlier fetch their episode list once on the next scan; the title contract gains the
  additive `score` field per episode.

### Fixes

- Apple apps: replaced non-native styling patterns across sheets, player controls and settings with
  standard SwiftUI/AppKit patterns so `gui-review --fail-on warn` passes with zero warnings (#81).
- The Apple TV app starts again. Since TestFlight build 26 it aborted at launch because the book
  import linked PDFKit, which the Apple TV does not have; the tvOS simulator has it, so no check
  saw it. `make apple-check` now builds tvOS for the device and fails if the app links PDFKit or
  WebKit, and `scripts/testflight.sh tvos` runs the same check before export (#80).

### Dependencies

- Rust toolchain pinned to 1.100.1; rustls updated to 0.23.48 using the `aws_lc_rs` crypto provider
  (#75).

## [0.2.0] - 2026-12-03

### Books

- The title page lists a book's authors like the cast of a film: each with their Wikidata id and
  portrait, and the sheet behind them lists their films, series and books. The format card gives
  its buttons their own row, shows the year once and capitalises genres.
- PDFs name their own title and author (the info dictionary, Word's UTF-16 strings included), and
  the folders the server made up for unknown data (`Importiert`, `Unbekannt`) no longer become a
  title or an author. A work that already carries such a placeholder name takes its file's title
  and authors on the next scan; names from Wikidata or a person are never touched.
- `PUT /api/v1/books/{id}/cover` puts a cover beside the book file (`<name>-poster.jpg` or
  `.png`), never over an image that is already there; the title shows it at once. The app sends
  a PDF's first page as its cover.
- Merging two works keeps highlights, notes and bookmarks, and the web reader falls back to the
  saved position or the first chapter when a chapter link is broken.

### Security

- Behind a reverse proxy the local-network check reads `X-Forwarded-For` from the rightmost hop and
  fails closed on unparseable headers, so a spoofed client address cannot reach local-only setup
  or bypass remote bitrate limits.
- EAPI session cookies go only to the exact origin they came from, never to third-party download
  hosts.

### Fixes and speed

- Apple apps: history badges on the Activity page wrap inside the card instead of widening the
  page on iPhone.
- Web: segmented controls wrap on narrow screens, and small buttons get touch targets of at least
  40 px.
- The catalogue lists titles faster and the home page counts unmatched files without loading them.

### Dependencies

- symaira-corekit 0.29.0 (Rust crates and Swift package), sha2 0.11.3, rustls and mdns-sd updates,
  pin-project-lite 0.2.19 (0.2.17 was yanked).

## [0.1.0] - 2026-12-01

First release: the MVP roadmap M1 to M5 plus books and audiobooks (Stufe 2). Self-hosted, not in
the App Store; the Apple apps are distributed through internal TestFlight (D81).

### Server and web (M1)

- Rust server, CLI and MCP in one binary with a server-rendered web UI; Docker image for Linux
  amd64/arm64 and a notarized macOS server app.
- Libraries for films, series, books and audiobooks with folder watch, metadata from open sources
  (Wikidata, TVmaze; TMDB display-only), age ratings of every Wikidata system.
- Accounts, profiles and rights: deny by default per route, account ∩ profile ∩ server rules,
  child profiles, invitations, devices and pairing, second factor.
- Playback with direct play, remux to HLS and LGPL FFmpeg transcoding; watch history and
  progress per profile.
- Simple by default, advanced on request: one-page setup, automatic media folder, expert pages
  behind the per-account advanced view.

### Acquisition (M2a, M2b)

- Wishes with approval, quotas and rules; indexers over Newznab and Torznab; SABnzbd, NZBGet and
  qBittorrent as clients; takeover of wishes, indexers and clients from Sonarr, Radarr,
  Prowlarr and Mediarium, of libraries from Audiobookshelf and Calibre with the listening
  progress from Audiobookshelf;
  watch history from Plex, Jellyfin and Emby, read only.
- Built-in Usenet engine (NNTP with TLS, yEnc, PAR2 repair, RAR extraction) and built-in torrent
  engine.
- Targeted requests for exact media versions and safe quality replacement through the journal.
- Direct book sources the operator configures with an own account, off by default, nothing
  bundled (D93).
- RAR archives are extracted in the sandboxed helper `symmedia-unrar`, never in the server
  process (D94).
- Destructive file operations only through journal and trash; every mutation through proposal
  and approval, agent keys can never approve.

### Apple apps (M3 to M5)

- One SwiftUI app for iPhone, iPad, Mac and Apple TV: Home shelves, library, title pages with
  facts and critics, search, Discover and wishes, activity and history.
- Offline downloads on iPhone, iPad and Mac with progress sync.
- Native reader like Apple Books for EPUB and PDF: pages, themes and fonts, highlights in five
  colors, notes and bookmarks synced through the server, foldable contents, Handoff, opening
  books from Finder, Files, Mail and drag and drop (D91).
- Audiobook player with chapters, speed and sleep timer.
- Link from the app to the web interface for managing the server (D92).

### Fixed in this release

- A stopped server no longer waits for open event streams (#69).
- Placeholder tiles stay visible in light mode (#61).
- The size of the MCP tool catalog is gated in the tests (#63).
- A book opened from Finder at launch waits for the account instead of refusing it.
