# Licences

zeta's own code: **0BSD** (Liminal's licence, D21).

```
Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

## zsh

zeta is a Rust translation of the Z shell, using zsh's own sources (pcxmac-dev/zsh, a fork of
zsh-users/zsh) as its core example (D26). Where zeta follows zsh's permissive sources closely, the
file says so in its header, and this notice applies to it (zsh's LICENCE):

```
The Z Shell is copyright (c) 1992-2017 Paul Falstad, Richard Coleman,
Zoltán Hidvégi, Andrew Main, Peter Stephenson, Sven Wischnowsky, and
others.  All rights reserved.  Individual authors, whether or not
specifically named, retain copyright in all changes; in what follows, they
are referred to as `the Zsh Development Group'.  This is for convenience
only and this body has no legal status.  The Z shell is distributed under
the following licence; any provisions made in individual files take
precedence.

Permission is hereby granted, without written agreement and without
licence or royalty fees, to use, copy, modify, and distribute this
software and to distribute modified versions of this software for any
purpose, provided that the above copyright notice and the following
two paragraphs appear in all copies of this software.

In no event shall the Zsh Development Group be liable to any party for
direct, indirect, special, incidental, or consequential damages arising out
of the use of this software and its documentation, even if the Zsh
Development Group have been advised of the possibility of such damage.

The Zsh Development Group specifically disclaim any warranties, including,
but not limited to, the implied warranties of merchantability and fitness
for a particular purpose.  The software provided hereunder is on an "as is"
basis, and the Zsh Development Group have no obligation to provide
maintenance, support, updates, enhancements, or modifications.
```

zsh files under the GPL (some shell functions; their headers say so) are never followed or copied
(D21). zshrs is read for reference only; nothing is copied from it (D26).

### Individual source notice

The following notice applies to translations of Src/lex.c, Src/parse.c, Src/zsh.h, Src/exec.c, Src/jobs.c, Src/signals.c, Src/loop.c, Src/utils.c, Src/builtin.c, Src/params.c, Src/subst.c, Src/math.c, Src/text.c, Src/hist.c, Src/glob.c and the ZLE files named in docs/T65.md.

~~~
Copyright (c) 1992-1997 Paul Falstad
All rights reserved.

Permission is hereby granted, without written agreement and without
license or royalty fees, to use, copy, modify, and distribute this
software and to distribute modified versions of this software for any
purpose, provided that the above copyright notice and the following
two paragraphs appear in all copies of this software.

In no event shall Paul Falstad or the Zsh Development Group be liable
to any party for direct, indirect, special, incidental, or consequential
damages arising out of the use of this software and its documentation,
even if Paul Falstad and the Zsh Development Group have been advised of
the possibility of such damage.

Paul Falstad and the Zsh Development Group specifically disclaim any
warranties, including, but not limited to, the implied warranties of
merchantability and fitness for a particular purpose.  The software
provided hereunder is on an "as is" basis, and Paul Falstad and the
Zsh Development Group have no obligation to provide maintenance,
support, updates, enhancements, or modifications.
~~~

### Vi text objects

The following notice applies to the word selections following Src/Zle/textobjects.c.

~~~
Copyright (c) 2014 Oliver Kiddle
All rights reserved.

Permission is hereby granted, without written agreement and without
license or royalty fees, to use, copy, modify, and distribute this
software and to distribute modified versions of this software for any
purpose, provided that the above copyright notice and the following
two paragraphs appear in all copies of this software.

In no event shall Oliver Kiddle or the Zsh Development Group be liable
to any party for direct, indirect, special, incidental, or consequential
damages arising out of the use of this software and its documentation,
even if Oliver Kiddle and the Zsh Development Group have been advised of
the possibility of such damage.

Oliver Kiddle and the Zsh Development Group specifically disclaim any
warranties, including, but not limited to, the implied warranties of
merchantability and fitness for a particular purpose.  The software
provided hereunder is on an "as is" basis, and Oliver Kiddle and the
Zsh Development Group have no obligation to provide maintenance,
support, updates, enhancements, or modifications.
~~~

### Pattern matcher

The Rust matcher follows the behaviour described in Src/pattern.c. The source carries these notices.

~~~
Copyright (c) 1999 Peter Stephenson
All rights reserved.

Permission is hereby granted, without written agreement and without
license or royalty fees, to use, copy, modify, and distribute this
software and to distribute modified versions of this software for any
purpose, provided that the above copyright notice and the following
two paragraphs appear in all copies of this software.

In no event shall Peter Stephenson or the Zsh Development Group be liable
to any party for direct, indirect, special, incidental, or consequential
damages arising out of the use of this software and its documentation,
even if Peter Stephenson and the Zsh Development Group have been advised of
the possibility of such damage.

Peter Stephenson and the Zsh Development Group specifically disclaim any
warranties, including, but not limited to, the implied warranties of
merchantability and fitness for a particular purpose.  The software
provided hereunder is on an "as is" basis, and Peter Stephenson and the
Zsh Development Group have no obligation to provide maintenance,
support, updates, enhancements, or modifications.

Pattern matching code derived from the regexp library by Henry
Spencer, which has the following copyright.

Copyright (c) 1986 by University of Toronto.
Written by Henry Spencer.  Not derived from licensed software.

Permission is granted to anyone to use this software for any
purpose on any computer system, and to redistribute it freely,
subject to the following restrictions:

1. The author is not responsible for the consequences of use of
	this software, no matter how awful, even if they arise
	from defects in it.

2. The origin of this software must not be misrepresented, either
	by explicit claim or by omission.

3. Altered versions must be plainly marked as such, and must not
	be misrepresented as being the original software.
~~~

### Windows batch arguments

The batch-file argument encoding in `zeta-exec/src/platform/windows.rs` follows the Rust standard library's `sys/args/windows.rs` under its MIT license.

~~~
MIT License

Copyright (c) The Rust Project Contributors

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
~~~

### Src/module.c

~~~
Copyright (c) 1996-1997 Zoltán Hidvégi
All rights reserved.

Permission is hereby granted, without written agreement and without
license or royalty fees, to use, copy, modify, and distribute this
software and to distribute modified versions of this software for any
purpose, provided that the above copyright notice and the following
two paragraphs appear in all copies of this software.

In no event shall Zoltán Hidvégi or the Zsh Development Group be liable
to any party for direct, indirect, special, incidental, or consequential
damages arising out of the use of this software and its documentation,
even if Zoltán Hidvégi and the Zsh Development Group have been advised of
the possibility of such damage.

Zoltán Hidvégi and the Zsh Development Group specifically disclaim any
warranties, including, but not limited to, the implied warranties of
merchantability and fitness for a particular purpose.  The software
provided hereunder is on an "as is" basis, and Zoltán Hidvégi and the
Zsh Development Group have no obligation to provide maintenance,
support, updates, enhancements, or modifications.
~~~

### Src/Zle/complete.c, Src/Modules/parameter.c and Src/Modules/zpty.c

~~~
Copyright (c) 1999 Sven Wischnowsky
Copyright (c) 2000 Sven Wischnowsky (Src/Modules/zpty.c)
All rights reserved.

Permission is hereby granted, without written agreement and without
license or royalty fees, to use, copy, modify, and distribute this
software and to distribute modified versions of this software for any
purpose, provided that the above copyright notice and the following
two paragraphs appear in all copies of this software.

In no event shall Sven Wischnowsky or the Zsh Development Group be liable
to any party for direct, indirect, special, incidental, or consequential
damages arising out of the use of this software and its documentation,
even if Sven Wischnowsky and the Zsh Development Group have been advised of
the possibility of such damage.

Sven Wischnowsky and the Zsh Development Group specifically disclaim any
warranties, including, but not limited to, the implied warranties of
merchantability and fitness for a particular purpose.  The software
provided hereunder is on an "as is" basis, and Sven Wischnowsky and the
Zsh Development Group have no obligation to provide maintenance,
support, updates, enhancements, or modifications.
~~~

### Src/Modules/system.c

~~~
Copyright (c) 1998-2003 Peter Stephenson
All rights reserved.

Permission is hereby granted, without written agreement and without
license or royalty fees, to use, copy, modify, and distribute this
software and to distribute modified versions of this software for any
purpose, provided that the above copyright notice and the following
two paragraphs appear in all copies of this software.

In no event shall Peter Stephenson or the Zsh Development
Group be liable to any party for direct, indirect, special, incidental,
or consequential damages arising out of the use of this software and
its documentation, even if Peter Stephenson, and the Zsh
Development Group have been advised of the possibility of such damage.

Peter Stephenson and the Zsh Development Group specifically
disclaim any warranties, including, but not limited to, the implied
warranties of merchantability and fitness for a particular purpose.  The
software provided hereunder is on an "as is" basis, and Peter Stephenson
and the Zsh Development Group have no obligation to provide maintenance,
support, updates, enhancements, or modifications.
~~~

### Src/Modules/mathfunc.c

~~~
Copyright (c) 1999 Peter Stephenson
All rights reserved.

Permission is hereby granted, without written agreement and without
license or royalty fees, to use, copy, modify, and distribute this
software and to distribute modified versions of this software for any
purpose, provided that the above copyright notice and the following
two paragraphs appear in all copies of this software.

In no event shall Peter Stephenson or the Zsh Development Group be liable
to any party for direct, indirect, special, incidental, or consequential
damages arising out of the use of this software and its documentation,
even if Peter Stephenson and the Zsh Development Group have been advised of
the possibility of such damage.

Peter Stephenson and the Zsh Development Group specifically disclaim any
warranties, including, but not limited to, the implied warranties of
merchantability and fitness for a particular purpose.  The software
provided hereunder is on an "as is" basis, and Peter Stephenson and the
Zsh Development Group have no obligation to provide maintenance,
support, updates, enhancements, or modifications.
~~~

### Src/Modules/datetime.c and Src/Modules/langinfo.c

~~~
Copyright (c) 2002 Peter Stephenson, Clint Adams
All rights reserved.

Permission is hereby granted, without written agreement and without
license or royalty fees, to use, copy, modify, and distribute this
software and to distribute modified versions of this software for any
purpose, provided that the above copyright notice and the following
two paragraphs appear in all copies of this software.

In no event shall Peter Stephenson, Clint Adams or the Zsh Development Group
be liable to any party for direct, indirect, special, incidental, or
consequential damages arising out of the use of this software and its
documentation, even if Peter Stephenson, Clint Adams and the Zsh
Development Group have been advised of the possibility of such damage.

Peter Stephenson, Clint Adams and the Zsh Development Group specifically
disclaim any warranties, including, but not limited to, the implied
warranties of merchantability and fitness for a particular purpose.
The software provided hereunder is on an "as is" basis, and Peter
Stephenson, Clint Adams and the Zsh Development Group have no obligation
to provide maintenance, support, updates, enhancements, or modifications.
~~~

### Src/Modules/terminfo.c

~~~
Copyright (c) 2000 Sven Wishnowsky, Clint Adams
All rights reserved.

Permission is hereby granted, without written agreement and without
license or royalty fees, to use, copy, modify, and distribute this
software and to distribute modified versions of this software for any
purpose, provided that the above copyright notice and the following
two paragraphs appear in all copies of this software.

In no event shall Sven Wishnowsky, Clint Adams or the Zsh Development Group
be liable to any party for direct, indirect, special, incidental, or
consequential damages arising out of the use of this software and its
documentation, even if Sven Wishnowsky, Clint Adams and the Zsh
Development Group have been advised of the possibility of such damage.

Sven Wishnowsky, Clint Adams and the Zsh Development Group specifically
disclaim any warranties, including, but not limited to, the implied
warranties of merchantability and fitness for a particular purpose.
The software provided hereunder is on an "as is" basis, and Sven
Wishnowsky, Clint Adams and the Zsh Development Group have no obligation
to provide maintenance, support, updates, enhancements, or modifications.
~~~

## self_cell

The function cache uses self_cell by Lukas Bergdoll under the Apache License, Version 2.0.
The licence is included in [LICENSE-self_cell](LICENSE-self_cell).
