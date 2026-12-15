module.exports.send = async function (body) {
    await Deno.core.ops.op_comms_send_string(body.message, "");
    return {}
}

module.exports.sendBinary = async function (body) {
    // [buffers, recipients]: `data` is the older form, a broadcast; so is `peerData` with no address
    const groups = [[body.data, [null]]];
    for (const peerData of body.peerData ?? []) {
        const addressed = Array.isArray(peerData.address) && peerData.address.length > 0;
        groups.push([peerData.data, addressed ? peerData.address : [null]]);
    }
    const total = groups.reduce((n, [buffers, recipients]) => n + buffers.length * recipients.length, 0);
    let done = 0;
    send: for (const [buffers, recipients] of groups) {
        for (const recipient of recipients) {
            for (const buffer of buffers) {
                done++;
                if (!(await Deno.core.ops.op_comms_send_binary_single(new Uint8Array(buffer), recipient))) {
                    // nothing more can be sent this tick: count the rest as dropped in one call
                    Deno.core.ops.op_comms_drop_binary(total - done);
                    break send;
                }
            }
        }
    }

    const data = (await Deno.core.ops.op_comms_recv_binary()).map((item) => new Uint8Array(item));
    return {
        data
    }
}
