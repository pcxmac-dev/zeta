# Licences

zrsh's own code: **0BSD** (Liminal's licence, D21).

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

zrsh is a Rust translation of the Z shell, using zsh's own sources (pcxmac-dev/zsh, a fork of
zsh-users/zsh) as its core example (D26). Where zrsh follows zsh's permissive sources closely, the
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

The following notice applies to translations of Src/lex.c, Src/parse.c, Src/zsh.h, Src/exec.c, Src/jobs.c, Src/loop.c, Src/utils.c, Src/builtin.c, Src/params.c, Src/subst.c and Src/math.c.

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

### Windows batch arguments

The batch-file argument encoding in `zrsh-exec/src/platform/windows.rs` follows the Rust standard library's `sys/args/windows.rs` under its MIT license.

~~~
MIT License

Copyright (c) The Rust Project Contributors

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
~~~
