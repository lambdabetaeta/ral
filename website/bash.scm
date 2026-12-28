; What the site inks in a bash script, by the names of editors/tree-sitter-ral/queries.

(command_name) @function.call
(declaration_command ["declare" "export" "local" "readonly" "typeset"] @function.call)
["$(" "<(" ">("] @operator.force

["if" "then" "elif" "else" "fi" "case" "esac" "for" "while" "until" "do" "done" "in"
 "function" "[[" "]]" "[" "]"] @keyword

[(string) (raw_string) (ansi_c_string) (heredoc_body) (heredoc_start)] @string
[(command_substitution) (process_substitution)] @embedded
[(number) (file_descriptor)] @number

(variable_name) @variable
[(simple_expansion) (expansion)] @variable
(variable_assignment name: (variable_name) @variable.declaration)
(variable_assignment name: (subscript name: (variable_name) @variable.declaration))
(for_statement variable: (variable_name) @variable.declaration)
(function_definition name: (word) @variable.declaration)

["=" "+=" "|" "||" "&&" "&" "<" ">" ">>" ">&" "&>" "<<<" "!"] @operator
["(" ")" "((" "))" "{" "}" ";" ";;"] @punctuation

(comment) @comment
