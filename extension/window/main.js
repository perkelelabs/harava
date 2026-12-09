// Starts the window, or shows the page in the window that is open:
//
//   gjs -m main.js [suggestions | list | usage | history | remove]
//
// `remove` and `dry-run` are old names of `list`.
import System from 'system';

import {HaravaApplication} from './app.js';

System.exit(await new HaravaApplication().runAsync([System.programInvocationName, ...ARGV]));
