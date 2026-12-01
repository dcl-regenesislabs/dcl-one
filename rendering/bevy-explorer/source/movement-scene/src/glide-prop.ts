// The glider prop. Only GLIDING changes the movement (isGliding). The other states time the glider's clips.
// Its own module so the animation parameters read it without loading the movement model.
export enum GlideProp { CLOSED, OPENING, GLIDING, CLOSING }
