import unittest

try:
    from .normalization import normalize_items, normalize_track
except ImportError:
    from normalization import normalize_items, normalize_track


class NormalizeTrackTests(unittest.TestCase):
    def test_normalizes_track_metadata_without_playback_urls(self) -> None:
        track = normalize_track({
            "resultType": "song",
            "videoId": "abc123_def4",
            "title": "Example song",
            "artists": [{"name": "Example artist", "id": "UCartist"}],
            "album": {"name": "Example album", "id": "MPREalbum"},
            "duration": "3:07",
            "thumbnails": [{"url": "small.jpg"}, {"url": "large.jpg"}],
            "isExplicit": True,
        })

        self.assertIsNotNone(track)
        assert track is not None
        self.assertEqual(track["id"], "youtube-music:track:abc123_def4")
        self.assertEqual(track["artist"], "Example artist")
        self.assertEqual(track["durationSeconds"], 187)
        self.assertEqual(track["artwork"], "large.jpg")
        self.assertTrue(track["isExplicit"])
        self.assertEqual(track["provider"], "youtube-music")
        self.assertNotIn("streamUrl", track)

    def test_missing_optional_metadata_is_safe(self) -> None:
        track = normalize_track({"videoId": "abc123_def4", "title": "Untitled details"})

        self.assertIsNotNone(track)
        assert track is not None
        self.assertEqual(track["artists"], [])
        self.assertEqual(track["durationSeconds"], None)
        self.assertEqual(track["artwork"], "")

    def test_collections_are_normalized_and_deduplicated(self) -> None:
        items = normalize_items([
            {"resultType": "playlist", "playlistId": "PL123456", "title": "Mix"},
            {"resultType": "playlist", "playlistId": "PL123456", "title": "Mix"},
            {"resultType": "album", "browseId": "MPRE456789", "title": "Album"},
        ])

        self.assertEqual([item["kind"] for item in items], ["playlist", "album"])
        self.assertEqual(items[0]["playlistId"], "PL123456")


if __name__ == "__main__":
    unittest.main()
