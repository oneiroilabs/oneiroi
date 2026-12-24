struct Dispatch {
    calls: u32,
    padding_0: u32,
    padding_1: u32,
    padding_2: u32,
}

@group(0) @binding(0) var<storage, read_write> arena: array<u32>;
@group(0) @binding(1) var<storage, read> calls: array<u32>;
var<immediate> dispatch: Dispatch;
