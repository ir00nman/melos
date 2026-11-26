package melos.builtin.ytm

import com.badmanners.murglar.lib.core.model.node.NamedPath
import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.node.NodeParameters.PagingType.ENDLESSLY_PAGEABLE
import com.badmanners.murglar.lib.core.model.node.NodeParameters.PagingType.NON_PAGEABLE
import com.badmanners.murglar.lib.core.model.node.NodeType.ALBUM
import com.badmanners.murglar.lib.core.model.node.NodeType.ARTIST
import com.badmanners.murglar.lib.core.model.node.NodeType.NODE
import com.badmanners.murglar.lib.core.model.node.NodeType.PLAYLIST
import com.badmanners.murglar.lib.core.model.node.NodeType.RADIO
import com.badmanners.murglar.lib.core.model.node.NodeType.TRACK
import com.badmanners.murglar.lib.core.model.node.RadioNodeUpdate
import com.badmanners.murglar.lib.core.model.radio.BaseRadio
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import com.badmanners.murglar.lib.core.node.BaseNodeResolver
import com.badmanners.murglar.lib.core.node.Directory
import com.badmanners.murglar.lib.core.node.LikeConfig
import com.badmanners.murglar.lib.core.node.MappedEntity
import com.badmanners.murglar.lib.core.node.Root
import com.badmanners.murglar.lib.core.node.Search
import com.badmanners.murglar.lib.core.node.Track
import melos.builtin.BuiltinMessages
import melos.builtin.FRadio
import melos.builtin.FTrack

class YtmNodeResolver(murglar: YtmMurglar, messages: BuiltinMessages) :
    BaseNodeResolver<YtmMurglar, BuiltinMessages>(murglar, messages) {

    private val ownRoots = setOf("myTracks", "myPlaylists", "myAlbums", "myArtists", "history")

    override val configurations = listOf(
        Root("charts", { "Чарты" }, NON_PAGEABLE, false, false, TRACK,
            nodeContentSupplier = { p, _, _ -> murglar.charts().convertTracks(p) }),
        Root("newReleases", { "Новинки" }, NON_PAGEABLE, true, false, ALBUM,
            nodeContentSupplier = { p, _, _ -> murglar.newReleases().convertAlbums(p) }),

        Root("myTracks", { "Понравившиеся" }, ENDLESSLY_PAGEABLE, false, true, TRACK,
            nodeContentSupplier = { p, page, _ -> murglar.myTracks(page).convertTracks(p) }),
        Root("myPlaylists", { "Плейлисты" }, ENDLESSLY_PAGEABLE, true, true, PLAYLIST,
            nodeContentSupplier = { p, page, _ -> murglar.myPlaylists(page).convertPlaylists(p) }),
        Root("myAlbums", { "Альбомы" }, ENDLESSLY_PAGEABLE, true, true, ALBUM,
            nodeContentSupplier = { p, page, _ -> murglar.myAlbums(page).convertAlbums(p) }),
        Root("myArtists", { "Исполнители" }, NON_PAGEABLE, true, true, ARTIST,
            nodeContentSupplier = { p, _, _ -> murglar.myArtists().convertArtists(p) }),
        Root("history", { "История" }, NON_PAGEABLE, false, true, TRACK,
            nodeContentSupplier = { p, _, _ -> murglar.history().convertTracks(p) }),

        Search("searchTracks", messages::tracksSearch, hasSubdirectories = false, contentNodeType = TRACK,
            nodeContentSupplier = { p, page, params -> murglar.searchTracks(params.getQuery(), page).convertTracks(p) }),
        Search("searchAlbums", messages::albumsSearch, hasSubdirectories = true, contentNodeType = ALBUM,
            nodeContentSupplier = { p, page, params -> murglar.searchAlbums(params.getQuery(), page).convertAlbums(p) }),
        Search("searchArtists", messages::artistsSearch, hasSubdirectories = true, contentNodeType = ARTIST,
            nodeContentSupplier = { p, page, params -> murglar.searchArtists(params.getQuery(), page).convertArtists(p) }),
        Search("searchPlaylists", messages::playlistsSearch, hasSubdirectories = true, contentNodeType = PLAYLIST,
            nodeContentSupplier = { p, page, params -> murglar.searchPlaylists(params.getQuery(), page).convertPlaylists(p) }),

        Directory("*/track-<trackId>/similar", NON_PAGEABLE, false, TRACK,
            nodeSupplier = { p, _ -> subdirectoryNode("similar", "Похожие треки", p) },
            nodeContentSupplier = { p, _, params -> murglar.radioTracks(params["trackId"]!!).filter { it.id != params["trackId"] }.convertTracks(p) }),
        Track("*/track-<trackId>", relatedPaths = ::relatedForTrack,
            like = LikeConfig(rootNodePath("myTracks"), ::likeTrack),
            nodeSupplier = { p, params -> murglar.getTrack(params["trackId"]!!).convertTrack(p) }),

        MappedEntity("*/album-<albumId>", NON_PAGEABLE, false, ALBUM, TRACK,
            nodeSupplier = { p, params -> murglar.albumWithTracks(params["albumId"]!!).first.convertAlbum(p) },
            nodeContentSupplier = { p, _, params -> murglar.albumWithTracks(params["albumId"]!!).second.convertTracks(p) }),

        MappedEntity("*/playlist-<playlistId>", ENDLESSLY_PAGEABLE, false, PLAYLIST, TRACK,
            nodeSupplier = { p, params -> murglar.playlistInfo(params["playlistId"]!!).convertPlaylist(p) },
            nodeContentSupplier = { p, page, params -> murglar.playlistTracks(params["playlistId"]!!, page).convertTracks(p) }),

        Directory("*/artist-<artistId>/popular", NON_PAGEABLE, false, TRACK,
            nodeSupplier = { p, _ -> subdirectoryNode("popular", messages.popularTracks, p) },
            nodeContentSupplier = { p, _, params -> murglar.artistPopular(params["artistId"]!!).convertTracks(p) }),
        Directory("*/artist-<artistId>/albums", NON_PAGEABLE, true, ALBUM,
            nodeSupplier = { p, _ -> subdirectoryNode("albums", messages.albums, p) },
            nodeContentSupplier = { p, _, params -> murglar.artistAlbums(params["artistId"]!!).convertAlbums(p) }),
        MappedEntity("*/artist-<artistId>", NON_PAGEABLE, true, ARTIST, NODE,
            nodeSupplier = { p, params -> murglar.artistInfo(params["artistId"]!!).convertArtist(p) },
            nodeContentSupplier = { p, _, _ ->
                listOf(
                    subdirectoryNode("popular", messages.popularTracks, p),
                    subdirectoryNode("albums", messages.albums, p),
                )
            }),

        MappedEntity("*/radio-<trackId>", ENDLESSLY_PAGEABLE, false, RADIO, TRACK,
            nodeSupplier = { p, params ->
                val seed = murglar.getTrack(params["trackId"]!!)
                node(FRadio(seed.id, "Волна: ${seed.title}", seed.artists, seed.smallCoverUrl, seed.bigCoverUrl, seed.id), p.child("radio-${seed.id}"))
            },
            radioContentSupplier = { radio, _, _ -> radioNext(radio) }),
    )

    override val isAvailable: Boolean = true
    override val supportsLikes: Boolean get() = murglar.loginResolver.isLogged

    override fun getRootNodes(onlyAvailable: Boolean): List<Node> =
        super.getRootNodes(false).filter { murglar.loginResolver.isLogged || it.nodeId !in ownRoots }

    private fun relatedForTrack(node: Node): List<NamedPath> {
        val t = node as? FTrack ?: return emptyList()
        return listOfNotNull(
            NamedPath("Волна по треку", RADIO, unmappedPath().child("radio-${t.id}")),
            t.albumId?.let { NamedPath(t.albumName ?: "Альбом", ALBUM, unmappedPath().child("album-$it")) },
        ) + t.artistIds.zip(t.artistNames).map { (id, name) -> NamedPath(name, ARTIST, unmappedPath().child("artist-$id")) } +
            NamedPath("Похожие треки", TRACK, unmappedPath().child("track-${t.id}").child("similar"))
    }

    private val played = mutableMapOf<String, MutableSet<String>>()

    private suspend fun radioNext(radio: BaseRadio): RadioNodeUpdate {
        val r = radio as FRadio
        val seen = played.getOrPut(r.id) { mutableSetOf(r.id) }
        val next = murglar.radioTracks(r.cursor ?: r.id).filter { seen.add(it.id) }.take(15)
        val updated = FRadio(r.id, r.title, r.description, r.smallCoverUrl, r.bigCoverUrl, next.lastOrNull()?.id ?: r.cursor)
            .apply { withNodeAttributes(radio) }
        return RadioNodeUpdate(updated, next.convertTracks(radio.nodePath))
    }

    private suspend fun likeTrack(node: Node, like: Boolean) = murglar.likeTrack((node as FTrack).id, like)

    override fun canGetNodeFromUrl(url: String): Boolean = YtmMurglar.parseYtmUrl(url) != null

    override suspend fun getNodeFromUrl(url: String): Node {
        val (kind, id) = YtmMurglar.parseYtmUrl(url) ?: error("Ссылка YouTube Music не распознана")
        val parent = unmappedPath()
        return when (kind) {
            "track" -> murglar.getTrack(id).convertTrack(parent)
            "album" -> murglar.albumWithTracks(id).first.convertAlbum(parent)
            "playlist" -> murglar.playlistInfo(id).convertPlaylist(parent)
            "artist" -> murglar.artistInfo(id).convertArtist(parent)
            else -> error("Тип ссылки $kind не поддерживается")
        }
    }

    @Suppress("UNCHECKED_CAST")
    override suspend fun getTracksByMediaIds(mediaIds: List<String>): List<BaseTrack> =
        murglar.getTracksByMediaIds(mediaIds).convertTracks(unmappedPath()) as List<BaseTrack>
}
