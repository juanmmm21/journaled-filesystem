# 0002 — Sin memoria dinámica y con un tamaño máximo

**Estado:** aceptada (2026-12-23)

## Contexto

El sistema de ficheros corre dentro del núcleo de Vitrine, que no reparte memoria por bytes y tiene una pila de 64 KiB.

## Decisión

- La memoria que hace falta (16 bloques y poco más, unos 72 KiB) es un `Storage` que pone quien monta el disco.
- Una transacción cambia como mucho 12 bloques de contabilidad. La que más usa, mover un fichero encima de otro, no llega.
- Un inodo apunta a 10 bloques, y los demás van en un único bloque índice: 4 MiB por fichero.
- El mapa de bloques ocupa un bloque: 128 MiB de disco.

## Consecuencias

- El mismo crate sirve en el núcleo, en el navegador y en las herramientas del anfitrión.
- Buscar un nombre en una carpeta es recorrerla. Para carpetas de cientos de ficheros sobra.
