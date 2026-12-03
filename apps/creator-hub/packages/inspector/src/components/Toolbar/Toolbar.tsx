import { getSelectedRenderer } from '../../lib/renderer/controller';
import { BabylonToolbar } from './BabylonToolbar';
import { BevyToolbar } from './BevyToolbar';

/**
 * The 3D viewport toolbar. Bevy has the Run preview toolbar; Babylon keeps its own,
 * unchanged.
 */
const Toolbar = () => (getSelectedRenderer() === 'bevy' ? <BevyToolbar /> : <BabylonToolbar />);

export default Toolbar;
