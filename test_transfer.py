import json
import os
import select
import socket
import subprocess
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from http.client import HTTPConnection
from pathlib import Path
from threading import Barrier
from urllib.parse import quote, urlsplit


BINARY = Path(os.environ.get('PEREBROS', Path(__file__).parent / 'target/release/perebros')).resolve()
TRANSFER = {'X-Transfer': '1'}


class TransferTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        self.inbox = self.home / 'Downloads' / 'Perebros'

    def start(self, *paths):
        process = subprocess.Popen(
            [BINARY, '--local', '--', *paths], cwd=self.home,
            env={**os.environ, 'HOME': str(self.home)},
            stdout=subprocess.PIPE, encoding='utf-8',
        )
        self.addCleanup(self.stop, process)
        self.assertTrue(select.select([process.stdout], [], [], 5)[0], 'Startup timed out')
        line = process.stdout.readline().strip()
        self.assertRegex(line, r'^Perebros: http://127\.0\.0\.1:\d+/$')
        self.mac = urlsplit(line.split(' ', 1)[1])
        pair = self.request(self.mac, 'pair')
        self.assertTrue(pair['qr'])
        self.phone = urlsplit(pair['url'])
        self.assertEqual(self.phone.hostname, '127.0.0.1')
        self.assertNotEqual(self.phone.port, self.mac.port)

    def stop(self, process):
        try:
            if hasattr(self, 'mac'):
                self.request(self.mac, 'stop', 'POST', status=204, **TRANSFER)
                self.assertEqual(process.wait(timeout=5), 0)
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            process.stdout.close()

    def request(self, server, path, method='GET', body=None, status=200, **headers):
        with closing(HTTPConnection(server.netloc, timeout=5)) as conn:
            conn.request(method, path if path.startswith('/') else server.path + path, body, headers)
            with conn.getresponse() as response:
                self.assertEqual(response.status, status, f'{method} {path}')
                data = response.read()
                return json.loads(data) if response.headers.get_content_type() == 'application/json' else data

    def upload(self, server, name, body, status=200):
        return self.request(server, 'upload', 'POST', body, status,
                            **{'X-Filename': quote(name), **TRANSFER})

    def partial_upload(self, name):
        conn = HTTPConnection(self.phone.netloc, timeout=5)
        self.addCleanup(conn.close)
        conn.request('POST', self.phone.path + 'upload', b'first', {
            **TRANSFER, 'X-Filename': quote(name), 'Content-Length': '6', 'Connection': 'close',
        })
        return conn

    def test_share_and_revoke(self):
        self.start()
        content = bytes(range(256)) * 1025
        self.upload(self.mac, 'мой файл.bin', content)
        item, = self.request(self.phone, 'state')['files']
        self.assertEqual(item['name'], 'мой файл.bin')
        path = 'files/' + item['id']
        self.assertEqual(self.request(self.phone, path), content)
        self.request(self.phone, path, 'DELETE', status=404, **TRANSFER)
        self.request(self.mac, path, 'DELETE', status=204, **TRANSFER)
        self.request(self.phone, path, status=404)

    def test_original_supports_simultaneous_downloads_and_survives_revoke(self):
        original = self.home / 'тест 1.bin'
        content = bytes(range(251)) * 4096
        original.write_bytes(content)
        self.start(original)
        item, = self.request(self.phone, 'state')['files']
        self.assertEqual(item['name'], original.name)
        self.assertEqual(item['size'], len(content))
        path = 'files/' + item['id']
        ready = Barrier(2, timeout=5)

        def download():
            ready.wait()
            return self.request(self.phone, path)

        with ThreadPoolExecutor(max_workers=2) as pool:
            downloads = [pool.submit(download) for _ in range(2)]
            for result in downloads:
                self.assertEqual(result.result(), content)
        self.request(self.mac, path, 'DELETE', status=204, **TRANSFER)
        self.request(self.phone, path, status=404)
        self.assertEqual(original.read_bytes(), content)

    def test_phone_uploads_survive_name_collisions_and_stay_private(self):
        self.start()
        self.upload(self.phone, 'Фото.jpg', b'original')
        self.upload(self.phone, 'Фото.jpg', b'')
        self.assertEqual((self.inbox / 'Фото.jpg').read_bytes(), b'original')
        self.assertEqual((self.inbox / 'Фото (1).jpg').read_bytes(), b'')
        self.assertEqual(self.request(self.mac, 'state')['received'][0]['name'], 'Фото (1).jpg')
        self.assertEqual(self.request(self.phone, 'state'), {'files': []})

    def test_live_updates_connect_and_revoke(self):
        self.start()
        def subscribe(server):
            conn = HTTPConnection(server.netloc, timeout=5)
            self.addCleanup(conn.close)
            conn.request('GET', server.path + 'events')
            stream = conn.getresponse()
            self.addCleanup(stream.close)
            self.assertEqual(stream.headers.get_content_type(), 'text/event-stream')
            def event():
                line = stream.readline()
                self.assertTrue(line.startswith(b'data: '))
                self.assertEqual(stream.readline(), b'\n')
                return json.loads(line[6:])
            return event

        desktop = subscribe(self.mac)
        self.assertFalse(desktop()['connected'])
        phone = subscribe(self.phone)
        self.assertEqual(phone(), {'files': []})
        self.assertTrue(desktop()['connected'])
        item = self.upload(self.mac, 'новый.txt', b'content')
        self.assertEqual(phone(), {'files': [item]})
        self.request(self.mac, 'files/' + item['id'], 'DELETE', status=204, **TRANSFER)
        self.assertEqual(phone(), {'files': []})

    def test_unfinished_upload_does_not_block_or_overwrite_another(self):
        self.start()
        slow = self.partial_upload('same.txt')
        fast = self.upload(self.phone, 'same.txt', b'second')
        self.assertEqual((self.inbox / fast['name']).read_bytes(), b'second')
        self.assertEqual(self.request(self.mac, 'state')['received'], [fast])
        slow.send(b'!')
        with slow.getresponse() as response:
            self.assertEqual(response.status, 200)
            first = json.load(response)
        self.assertNotEqual(first['name'], fast['name'])
        self.assertEqual((self.inbox / first['name']).read_bytes(), b'first!')
        self.assertEqual((self.inbox / fast['name']).read_bytes(), b'second')

    def test_interrupted_upload_is_not_published(self):
        self.start()
        conn = self.partial_upload('broken.txt')
        conn.sock.shutdown(socket.SHUT_WR)
        # Wait for the server to finish handling the short body, with or without an error reply.
        try:
            while conn.sock.recv(4096):
                pass
        except ConnectionResetError:
            pass
        self.assertEqual(self.request(self.mac, 'state')['received'], [])
        self.assertFalse((self.inbox / 'broken.txt').exists())

    def test_rejects_unpaired_access_and_invalid_paths(self):
        self.start()
        self.request(self.phone, '/state', status=404)
        self.request(self.phone, 'pair', status=404)
        self.request(self.phone, 'choose', 'POST', status=404, **TRANSFER)
        self.request(self.phone, 'stop', 'POST', status=404, **TRANSFER)
        self.request(self.phone, 'upload', 'POST', b'', status=400,
                     **{'Transfer-Encoding': 'chunked', 'X-Filename': 'bad', **TRANSFER})
        self.request(self.mac, 'state', status=404, Host='example.org')
        self.request(self.mac, 'stop', 'POST', status=403)
        outside = self.home / 'test'
        for name in ('../test', str(outside), 'a\\b', '..', 'bad\x00name'):
            self.upload(self.phone, name, b'bad', status=400)
        self.assertFalse(outside.exists())
        self.assertFalse(self.inbox.exists())
