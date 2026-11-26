package melos.builtin.spotify

import com.badmanners.murglar.lib.core.model.node.NamedPath
import com.badmanners.murglar.lib.core.model.node.Node
import com.badmanners.murglar.lib.core.model.node.NodeParameters.PagingType.ENDLESSLY_PAGEABLE
import com.badmanners.murglar.lib.core.model.node.NodeParameters.PagingType.NON_PAGEABLE
import com.badmanners.murglar.lib.core.model.node.NodeType.ALBUM
import com.badmanners.murglar.lib.core.model.node.NodeType.ARTIST
import com.badmanners.murglar.lib.core.model.node.NodeType.NODE
import com.badmanners.murglar.lib.core.model.node.NodeType.PLAYLIST
import com.badmanners.murglar.lib.core.model.node.NodeType.TRACK
import com.badmanners.murglar.lib.core.model.track.BaseTrack
import com.badmanners.murglar.lib.core.node.BaseNodeResolver
import com.badmanners.murglar.lib.core.node.Directory
import com.badmanners.murglar.lib.core.node.LikeConfig
import com.badmanners.murglar.lib.core.node.MappedEntity
import com.badmanners.murglar.lib.core.node.Root
import com.badmanners.murglar.lib.core.node.Search
import com.badmanners.murglar.lib.core.node.Track
import melos.builtin.BuiltinMessages
import melos.builtin.FAlbum
import melos.builtin.FArtist
import melos.builtin.FTrack

class SpotifyNodeResolver(murglar: SpotifyMurglar, messages: BuiltinMessages) :
    BaseNodeResolver<SpotifyMurglar, BuiltinMessages>(murglar, messages) {

    private val userRoots = setOf("topTracks", "recentTracks", "myTracks", "myPlaylists", "myAlbums", "myArtists")

    override val configurations = listOf(
        Root("topTracks", { "Топ треков" }, NON_PAGEABLE, false, true, TRACK,
            nodeContentSupplier = { p, _, _ -> murglar.topTracks().convertTracks(p) }),
        Root("recentTracks", { "Недавно в Spotify" }, NON_PAGEABLE, false, true, TRACK,
            nodeContentSupplier = { p, _, _ -> murglar.recentTracks().convertTracks(p) }),
        Root("myTracks", { "Любимые треки" }, ENDLESSLY_PAGEABLE, false, true, TRACK,
            nodeContentSupplier = { p, page, _ -> murglar.myTracks(page).convertTracks(p) }),
        Root("myPlaylists", { "Плейлисты" }, ENDLESSLY_PAGEABLE, true, true, PLAYLIST,
            nodeContentSupplier = { p, page, _ -> murglar.myPlaylists(page).convertPlaylists(p) }),
        Root("myAlbums", { "Альбомы" }, ENDLESSLY_PAGEABLE, true, true, ALBUM,
            nodeContentSupplier = { p, page, _ -> murglar.myAlbums(page).convertAlbums(p) }),
        Root("myArtists", { "Исполнители" }, NON_PAGEABLE, true, true, ARTIST,
            nodeContentSupplier = { p, _, _ -> murglar.myArtists().convertArtists(p) }),

        Search("searchTracks", messages::tracksSearch, hasSubdirectories = false, contentNodeType = TRACK,
            nodeContentSupplier = { p, page, params -> murglar.searchTracks(params.getQuery(), page).convertTracks(p) }),
        Search("searchAlbums", messages::albumsSearch, hasSubdirectories = true, contentNodeType = ALBUM,
            nodeContentSupplier = { p, page, params -> murglar.searchAlbums(params.getQuery(), page).convertAlbums(p) }),
        Search("searchArtists", messages::artistsSearch, hasSubdirectories = true, contentNodeType = ARTIST,
            nodeContentSupplier = { p, page, params -> murglar.searchArtists(params.getQuery(), page).convertArtists(p) }),
        Search("searchPlaylists", messages::playlistsSearch, hasSubdirectories = true, contentNodeType = PLAYLIST,
            nodeContentSupplier = { p, page, params -> murglar.searchPlaylists(params.getQuery(), page).convertPlaylists(p) }),

        Track("*/track-<trackId>", relatedPaths = ::relatedForTrack,
            like = LikeConfig(rootNodePath("myTracks"), ::likeTrack),
            nodeSupplier = { p, params -> murglar.getTrack(params["trackId"]!!).convertTrack(p) }),

        MappedEntity("*/album-<albumId>", ENDLESSLY_PAGEABLE, false, ALBUM, TRACK,
            relatedPaths = ::relatedForAlbum,
            like = LikeConfig(rootNodePath("myAlbums"), ::likeAlbum),
            nodeSupplier = { p, params -> murglar.albumInfo(params["albumId"]!!).convertAlbum(p) },
            nodeContentSupplier = { p, page, params -> murglar.albumTracks(params["albumId"]!!, page).convertTracks(p) }),

        MappedEntity("*/playlist-<playlistId>", ENDLESSLY_PAGEABLE, false, PLAYLIST, TRACK,
            nodeSupplier = { p, params -> murglar.playlistInfo(params["playlistId"]!!).convertPlaylist(p) },
            nodeContentSupplier = { p, page, params -> murglar.playlistTracks(params["playlistId"]!!, page).convertTracks(p) }),

        Directory("*/artist-<artistId>/popular", NON_PAGEABLE, false, TRACK,
            nodeSupplier = { p, _ -> subdirectoryNode("popular", messages.popularTracks, p) },
            nodeContentSupplier = { p, _, params -> murglar.artistPopular(params["artistId"]!!).convertTracks(p) }),
        Directory("*/artist-<artistId>/albums", ENDLESSLY_PAGEABLE, true, ALBUM,
            nodeSupplier = { p, _ -> subdirectoryNode("albums", messages.albums, p) },
            nodeContentSupplier = { p, page, params -> murglar.artistAlbums(params["artistId"]!!, page).convertAlbums(p) }),
        MappedEntity("*/artist-<artistId>", NON_PAGEABLE, true, ARTIST, NODE,
            like = LikeConfig(rootNodePath("myArtists"), ::likeArtist),
            nodeSupplier = { p, params -> murglar.artistInfo(params["artistId"]!!).convertArtist(p) },
            nodeContentSupplier = { p, _, _ ->
                listOf(
                    subdirectoryNode("popular", messages.popularTracks, p),
                    subdirectoryNode("albums", messages.albums, p),
                )
            }),
    )

    override val isAvailable: Boolean get() = murglar.loginResolver.isLogged

    override val supportsLikes: Boolean get() = murglar.isUserLogged

    override fun getRootNodes(onlyAvailable: Boolean): List<Node> {
        if (!murglar.loginResolver.isLogged) return emptyList()
        return super.getRootNodes(false).filter { murglar.isUserLogged || it.nodeId !in userRoots }
    }

    private fun relatedForTrack(node: Node): List<NamedPath> {
        val t = node as? FTrack ?: return emptyList()
        return listOfNotNull(
            t.albumId?.let { NamedPath(t.albumName ?: "Альбом", ALBUM, unmappedPath().child("album-$it")) },
        ) + t.artistIds.zip(t.artistNames).map { (id, name) -> NamedPath(name, ARTIST, unmappedPath().child("artist-$id")) }
    }

    private fun relatedForAlbum(node: Node): List<NamedPath> {
        val a = node as? FAlbum ?: return emptyList()
        return a.artistIds.zip(a.artistNames).map { (id, name) -> NamedPath(name, ARTIST, unmappedPath().child("artist-$id")) }
    }

    private suspend fun likeTrack(node: Node, like: Boolean) = murglar.likeTrack((node as FTrack).id, like)
    private suspend fun likeAlbum(node: Node, like: Boolean) = murglar.likeAlbum((node as FAlbum).id, like)
    private suspend fun likeArtist(node: Node, like: Boolean) = murglar.likeArtist((node as FArtist).id, like)

    override fun canGetNodeFromUrl(url: String): Boolean = SpotifyMurglar.parseSpotifyUrl(url) != null

    override suspend fun getNodeFromUrl(url: String): Node {
        val (kind, id) = SpotifyMurglar.parseSpotifyUrl(url) ?: error("Ссылка Spotify не распознана")
        val parent = unmappedPath()
        return when (kind) {
            "track" -> murglar.getTrack(id).convertTrack(parent)
            "album" -> murglar.albumInfo(id).convertAlbum(parent)
            "playlist" -> murglar.playlistInfo(id).convertPlaylist(parent)
            "artist" -> murglar.artistInfo(id).convertArtist(parent)
            else -> error("Тип ссылки $kind не поддерживается")
        }
    }

    @Suppress("UNCHECKED_CAST")
    override suspend fun getTracksByMediaIds(mediaIds: List<String>): List<BaseTrack> =
        murglar.getTracksByMediaIds(mediaIds).convertTracks(unmappedPath()) as List<BaseTrack>
}
