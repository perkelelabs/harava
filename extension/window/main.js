// Starts the window, or shows the page in the window that is open:
//
//   gjs -m main.js [suggestions | dry-run | usage | history]
import System from 'system';

import {HaravaApplication} from './app.js';

System.exit(await new HaravaApplication().runAsync([System.programInvocationName, ...ARGV]));
