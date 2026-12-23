# 0001 — Los datos van a bloques libres y la contabilidad, al diario

**Estado:** aceptada (2026-12-23)

## Contexto

Guardar un fichero son varias escrituras: los datos, dónde están, cuánto ocupa y qué bloques quedan libres. Si se va la luz entre dos de ellas, el disco se contradice. Además, el disco tiene caché: lo escrito puede llegar a medias o en otro orden hasta que se le pide vaciarla.

Pasarlo todo por el diario lo escribe todo dos veces y limita lo que cabe en una operación. Escribir los datos en su sitio deja ficheros mitad viejos, mitad nuevos.

## Decisión

- Un bloque de datos no se sobrescribe nunca: lo nuevo va a un bloque libre.
- Lo que apunta a los datos (inodos, carpetas, índices y mapa de bloques) son pocos bloques. Se copian al diario con una cabecera que lleva la suma de comprobación de todo.
- El orden de una transacción es: vaciar la caché, escribir el diario, vaciar la caché, y poner cada bloque en su sitio.
- El primer vaciado pone a salvo los datos nuevos y también lo que la transacción anterior dejó en su sitio, antes de pisar su copia. Por eso bastan dos.
- Lo que una transacción libera no se reutiliza hasta la siguiente: si no llega a hacerse, aún hace falta.
- Al montar, si la suma cuadra, se repite la última transacción. Repetirla no cambia nada si ya estaba entera.

## Consecuencias

- Cada operación ocurre entera o no ocurre, mida lo que mida la escritura. Sustituir un fichero por otro con `rename` también es de golpe.
- Al volver de una operación, lo hecho está a salvo. Cuesta dos vaciados por operación.
- Cambiar un byte escribe un bloque nuevo entero.
