// The rasterizer supplies the same position and perspective-correct texture
// coordinates as in pack.VERTEX. Only the appended fields are constant.
struct Surface {
    noperspective float4 svPos : SV_Position;
    linear float4 tc0 : TEXCOORD0;
    linear float tc1 : TEXCOORD1;
    nointerpolation uint4 lowY : TEXCOORD2;
    nointerpolation uint4 midY : TEXCOORD3;
    nointerpolation uint4 highY : TEXCOORD4;
    nointerpolation uint4 lowX : TEXCOORD5;
    nointerpolation uint4 midX : TEXCOORD6;
    nointerpolation uint4 highX : TEXCOORD7;
};
