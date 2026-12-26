// The functions in a browser: the extension runs on the browser test host of the SDK, each instance in a Web Worker,
// and its requests are sent with fetch to the fake ArcGIS server of tests/fake.rs, which has another origin than the
// page. The server answers no preflight, so a request that needs one fails.

export default ({ run, server, assert, assertEqual }) => {
    const layer = (path, ...options) =>
        run({ name: 'read_arcgis', arguments: [`${server}/rest/services/Fake/FeatureServer${path}`, ...options] });

    describe('read_arcgis', () => {
        it('reads every feature of a layer once', async () => {
            const result = await layer('/0');
            assertEqual(result.columns, ['OBJECTID', 'name', 'size', 'built', 'geometry'], 'the fields of the layer');
            const ids = result.rows.map(([id]) => Number(id)).sort((a, b) => a - b);
            assert(ids.length === 2500 && ids.every((id, i) => id === i + 1), `${ids.length} features`);
            assertEqual(result.liveRequests, 0, 'the extension dropped every request');
        });

        it('reads ranges of ids from a server without offsets', async () => {
            const { rows } = await layer('/1', null, 'OBJECTID <= 9');
            assertEqual(rows.map(([id, name]) => [Number(id), name]), [3, 6, 9].map(id => [id, `feature ${id}`]), 'rows');
        });
    });
};
